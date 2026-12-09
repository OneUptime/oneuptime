import { JSONObject } from "../JSON";

/*
 * MOVE MONITORS: EVERY MONITOR OF ONE GLOBAL PROBE, MOVED TO ANOTHER IN ONE
 * STEP (OneUptime issue #12952).
 *
 * A global probe is known by its key alone. One that comes back under a new
 * key - a Helm chart rendered by Argo CD or `helm template` with no key
 * pinned, a Docker Compose config.env written again - registers as a new
 * global probe of the same name, and every monitor stays on the old one,
 * which turns Disconnected and is never checked again. The server never
 * hands the old probe's monitors to the newcomer by itself: anyone holding
 * the registration key can register a probe of any name, so a name proves
 * nothing (Telemetry/API/ProbeIngest/Register.ts). A master admin can, on
 * Settings > Global Probes: Move Monitors re-points every monitor of the old
 * probe to the probe they pick, in every project, in one write
 * (Server/Utils/Probe/GlobalProbeMonitorMove).
 *
 * A monitor that already runs on the probe picked keeps both: its row of
 * the old probe is left as it is, and goes when the old probe is deleted.
 * Moving again moves nothing more.
 */

// Where Move Monitors posts, after /probe/<id of the probe moved from>.
export const GLOBAL_PROBE_MOVE_MONITORS_ROUTE: string = "/move-monitors";

// The probe to move to, in the request's body.
export const GLOBAL_PROBE_MOVE_MONITORS_TO_FIELD: string = "toProbeId";

export interface GlobalProbeMonitorMoveResult {
  // Monitors that ran on the probe and now run on the one picked.
  movedMonitorCount: number;
  /*
   * Monitors that ran on both already: their row of the probe moved from
   * is left as it is.
   */
  alreadyOnTargetMonitorCount: number;
}

// A count the server sent, or 0 for anything that is not one.
const readCount: (value: unknown) => number = (value: unknown): number => {
  return typeof value === "number" && Number.isFinite(value) && value > 0
    ? Math.floor(value)
    : 0;
};

export default class GlobalProbeMonitorMoveUtil {
  public static toJSON(result: GlobalProbeMonitorMoveResult): JSONObject {
    return {
      movedMonitorCount: result.movedMonitorCount,
      alreadyOnTargetMonitorCount: result.alreadyOnTargetMonitorCount,
    };
  }

  // The server's answer, as the Admin Dashboard reads it.
  public static fromJSON(
    json: JSONObject | null | undefined,
  ): GlobalProbeMonitorMoveResult {
    return {
      movedMonitorCount: readCount(json?.["movedMonitorCount"]),
      alreadyOnTargetMonitorCount: readCount(
        json?.["alreadyOnTargetMonitorCount"],
      ),
    };
  }
}
