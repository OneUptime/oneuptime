import Dictionary from "../Dictionary";
import { MAX_PROBE_PENDING_WORK_DUE_IN_MS } from "./ProbePendingWork";

/*
 * WHEN A PROBE'S NEXT MONITOR COMES DUE, SAID ON THE ANSWER TO ITS ASK FOR
 * MONITORS (#12311).
 *
 * Each of a probe's workers asks the server for the monitors that are due
 * at its moment of every minute (Probe/Jobs/Monitor/FetchList): 10 asks a
 * minute for a custom probe, whether or not any monitor can be due. A probe
 * whose monitors run every 10 minutes, or that has none, sent them all the
 * same, and almost every one claimed nothing.
 *
 * A claim that hands out every monitor that was due for the probe - fewer
 * than it could hand out, and fewer synthetic ones than the probe had room
 * for - now answers with this header: in how many milliseconds the probe's
 * next monitor that may be handed out comes due, or "none" when none is.
 * The probe asks again then, and the workers whose moments come before it
 * do not ask; work made due early (a monitor added, switched back on, its
 * interval changed) reaches the probe through its pending-work hints
 * (ProbePendingWorkFeature.Monitors).
 *
 * An answer without the header - a full batch, a claim held to the probe's
 * synthetic room, a server from before #12311 - says nothing of what is
 * left due, and the probe asks at every moment, as it always did. An older
 * probe never reads the header.
 */
export const PROBE_MONITORS_DUE_IN_HEADER: string =
  "x-oneuptime-monitors-due-in-ms";

// The header's value when no monitor the probe may be handed comes due.
export const NO_MONITOR_DUE: string = "none";

// A due time as the header carries it: a whole number of milliseconds.
const WHOLE_MILLISECONDS: RegExp = /^\d+$/;

type HeaderValue = string | Array<string> | undefined;

export default class ProbeMonitorsDue {
  /*
   * The header the server answers a claim with, counted from `now`: none
   * when it cannot say (`nextDueAt` undefined), "none" when no monitor
   * comes due (null), otherwise the milliseconds until the next one - 0
   * once it is due, and never past MAX_PROBE_PENDING_WORK_DUE_IN_MS.
   */
  public static buildHeader(data: {
    nextDueAt: Date | null | undefined;
    now: Date;
  }): Dictionary<string> {
    if (data.nextDueAt === undefined) {
      return {};
    }

    if (data.nextDueAt === null) {
      return { [PROBE_MONITORS_DUE_IN_HEADER]: NO_MONITOR_DUE };
    }

    const dueInMs: number = data.nextDueAt.getTime() - data.now.getTime();

    if (!Number.isFinite(dueInMs)) {
      return {};
    }

    return {
      [PROBE_MONITORS_DUE_IN_HEADER]: String(
        Math.min(
          Math.max(0, Math.floor(dueInMs)),
          MAX_PROBE_PENDING_WORK_DUE_IN_MS,
        ),
      ),
    };
  }

  /*
   * What an answer says: undefined when it has no such header, or one that
   * is not a whole number of milliseconds or "none" - an older server, or
   * a claim that may have left monitors due; null for "none"; otherwise
   * the milliseconds until the next monitor comes due, at least 0 and at
   * most MAX_PROBE_PENDING_WORK_DUE_IN_MS. Header names are matched
   * whatever their case.
   */
  public static readDueInMs(
    headers: Dictionary<HeaderValue> | null | undefined,
  ): number | null | undefined {
    if (!headers || typeof headers !== "object") {
      return undefined;
    }

    for (const [name, value] of Object.entries(headers)) {
      if (name.toLowerCase() !== PROBE_MONITORS_DUE_IN_HEADER) {
        continue;
      }

      const first: string | undefined = Array.isArray(value) ? value[0] : value;

      if (typeof first !== "string") {
        return undefined;
      }

      const text: string = first.trim();

      if (text === NO_MONITOR_DUE) {
        return null;
      }

      if (!WHOLE_MILLISECONDS.test(text)) {
        return undefined;
      }

      return Math.min(Number(text), MAX_PROBE_PENDING_WORK_DUE_IN_MS);
    }

    return undefined;
  }
}
