import ProbePendingWorkUtil, {
  ALL_PROBE_PENDING_WORK_FEATURES,
  MAX_PROBE_PENDING_WORK_DUE_IN_MS,
  PROBE_PENDING_WORK_DUE_IN_FIELD,
  PROBE_PENDING_WORK_FIELD,
  PROBE_PENDING_WORK_REFRESH_FIELD,
  PROBE_PENDING_WORK_REFRESH_INTERVAL_MS,
  ProbePendingWorkDueIn,
  ProbePendingWorkFeature,
  ProbePendingWorkFlags,
} from "../../../Types/Probe/ProbePendingWork";
import { JSONObject } from "../../../Types/JSON";

/*
 * WHAT A PROBE'S PENDING-WORK HINTS SAY, FROM WHAT ITS POLLS FOUND (#11745,
 * #12300).
 *
 * Each feature of a probe keeps these fields in the probe's Redis hash
 * (ProbePendingWorkHints):
 *
 * - `<feature>`: "1" or "0", whether the last poll recorded found work. The
 *   only field servers from before #12300 write and read.
 * - `<feature>:workAt`: when the last poll that found work started.
 * - `<feature>:emptyAt`: when the last poll that found nothing started.
 * - `<feature>:dueAt`: when that empty poll found the probe's next work
 *   comes due - a device's next poll, a vCenter's next collection - or ""
 *   when it found none, or did not look.
 * - `<feature>:markedAt`: until when work created for the probe - a Test
 *   Monitor, a connection test, a device added - is waiting for a poll
 *   (getMarkPendingFields). No poll writes it, so none can overwrite it.
 *
 * Times are milliseconds since the epoch, on the clock of the server that
 * answered the poll.
 *
 * The probe has work waiting when the flag says so, or when a poll found
 * work, or work was marked, later than the last poll found none. Judged by
 * when each poll started, not by the order their writes land in: an empty
 * poll's write waits for its due-time read, so it can land after a later
 * poll's "1", and must not hide it. Either sign of work counts, so a write
 * that lands late can cost one more poll, never a missed one.
 *
 * Only a feature with no work waiting has a due time.
 */

export interface ProbePendingWork {
  // Per feature: whether the probe has work waiting for it now.
  flags: ProbePendingWorkFlags;
  // Per feature with no work waiting: when its next work comes due.
  dueAtMs: Partial<Record<ProbePendingWorkFeature, number>>;
}

export const WORK_AT_FIELD_SUFFIX: string = ":workAt";
export const EMPTY_AT_FIELD_SUFFIX: string = ":emptyAt";
export const DUE_AT_FIELD_SUFFIX: string = ":dueAt";
export const MARKED_AT_FIELD_SUFFIX: string = ":markedAt";

/*
 * How far past the moment work is marked its mark reaches. A poll that
 * started before the work was saved finds none, and its "nothing" lands
 * whenever it lands - after the mark, often: it must not clear the mark.
 * Only a poll that started after the mark clears it, and that poll's claim
 * saw the work. The margin is for the clocks of the servers that wrote the
 * two, which need not agree to the millisecond; it costs at most one more
 * poll, by a probe that polls every ten seconds anyway.
 */
export const MARK_PENDING_MARGIN_MS: number = 5 * 1000;

function readMs(value: string | undefined): number | undefined {
  if (value === undefined || value === "") {
    return undefined;
  }

  const ms: number = Number(value);

  return Number.isFinite(ms) && ms > 0 ? Math.floor(ms) : undefined;
}

export default class ProbePendingWorkState {
  /*
   * The fields a poll's outcome writes, as HSET's field, value pairs: the
   * flag, when the poll started, and - for a poll that found nothing - the
   * due time it found, or "" for none.
   */
  public static getPollOutcomeFields(data: {
    feature: ProbePendingWorkFeature;
    hasWork: boolean;
    pollStartedAtMs: number;
    nextDueAtMs?: number | null | undefined;
  }): Array<string> {
    const feature: ProbePendingWorkFeature = data.feature;
    const startedAt: string = String(Math.floor(data.pollStartedAtMs));

    if (data.hasWork) {
      return [feature, "1", `${feature}${WORK_AT_FIELD_SUFFIX}`, startedAt];
    }

    const nextDueAtMs: number | null | undefined = data.nextDueAtMs;

    return [
      feature,
      "0",
      `${feature}${EMPTY_AT_FIELD_SUFFIX}`,
      startedAt,
      `${feature}${DUE_AT_FIELD_SUFFIX}`,
      typeof nextDueAtMs === "number" && Number.isFinite(nextDueAtMs)
        ? String(Math.floor(nextDueAtMs))
        : "",
    ];
  }

  /*
   * The fields that say work was created for the probe at `markedAtMs`:
   * the flag, and the mark, MARK_PENDING_MARGIN_MS on - which only a poll
   * that started after it clears.
   */
  public static getMarkPendingFields(data: {
    feature: ProbePendingWorkFeature;
    markedAtMs: number;
  }): Array<string> {
    return [
      data.feature,
      "1",
      `${data.feature}${MARKED_AT_FIELD_SUFFIX}`,
      String(Math.floor(data.markedAtMs) + MARK_PENDING_MARGIN_MS),
    ];
  }

  // What a probe's hash says, per feature it holds anything for.
  public static read(
    raw: Record<string, string> | null | undefined,
  ): ProbePendingWork | null {
    if (!raw) {
      return null;
    }

    const flags: ProbePendingWorkFlags = {};
    const dueAtMs: Partial<Record<ProbePendingWorkFeature, number>> = {};
    let count: number = 0;

    for (const feature of ALL_PROBE_PENDING_WORK_FEATURES) {
      const flag: string | undefined = raw[feature];
      const workAt: number | undefined = readMs(
        raw[`${feature}${WORK_AT_FIELD_SUFFIX}`],
      );
      const emptyAt: number | undefined = readMs(
        raw[`${feature}${EMPTY_AT_FIELD_SUFFIX}`],
      );
      const markedAt: number | undefined = readMs(
        raw[`${feature}${MARKED_AT_FIELD_SUFFIX}`],
      );

      if (
        flag === undefined &&
        workAt === undefined &&
        emptyAt === undefined &&
        markedAt === undefined
      ) {
        continue;
      }

      const isLaterThanEmpty: (at: number | undefined) => boolean = (
        at: number | undefined,
      ): boolean => {
        return at !== undefined && (emptyAt === undefined || at > emptyAt);
      };

      const hasWork: boolean =
        flag === "1" ||
        flag === "true" ||
        isLaterThanEmpty(workAt) ||
        isLaterThanEmpty(markedAt);

      flags[feature] = hasWork;
      count++;

      if (!hasWork) {
        const dueAt: number | undefined = readMs(
          raw[`${feature}${DUE_AT_FIELD_SUFFIX}`],
        );

        if (dueAt !== undefined) {
          dueAtMs[feature] = dueAt;
        }
      }
    }

    return count > 0 ? { flags, dueAtMs } : null;
  }

  /*
   * For the answer to a probe: per feature with a due time, how long until
   * it, from `nowMs` - 0 once it has passed, and never past
   * MAX_PROBE_PENDING_WORK_DUE_IN_MS. Null when no feature has one.
   */
  public static getDueInMs(
    pendingWork: ProbePendingWork,
    nowMs: number,
  ): ProbePendingWorkDueIn | null {
    const dueIn: ProbePendingWorkDueIn = {};
    let count: number = 0;

    for (const [feature, dueAt] of Object.entries(pendingWork.dueAtMs)) {
      if (
        !ProbePendingWorkUtil.isFeature(feature) ||
        typeof dueAt !== "number" ||
        pendingWork.flags[feature] !== false
      ) {
        continue;
      }

      dueIn[feature] = Math.min(
        Math.max(0, dueAt - nowMs),
        MAX_PROBE_PENDING_WORK_DUE_IN_MS,
      );
      count++;
    }

    return count > 0 ? dueIn : null;
  }

  /*
   * What a probe is told: the hints, for the features with a due time how
   * long until it (PROBE_PENDING_WORK_DUE_IN_FIELD), and how often it may
   * ask for them again between heartbeats
   * (PROBE_PENDING_WORK_REFRESH_FIELD).
   */
  public static toResponse(
    pendingWork: ProbePendingWork,
    nowMs: number,
  ): JSONObject {
    const response: JSONObject = {
      [PROBE_PENDING_WORK_FIELD]: { ...pendingWork.flags } as JSONObject,
      [PROBE_PENDING_WORK_REFRESH_FIELD]:
        PROBE_PENDING_WORK_REFRESH_INTERVAL_MS,
    };

    const dueIn: ProbePendingWorkDueIn | null =
      ProbePendingWorkState.getDueInMs(pendingWork, nowMs);

    if (dueIn) {
      response[PROBE_PENDING_WORK_DUE_IN_FIELD] = dueIn as JSONObject;
    }

    return response;
  }
}
