import FleetLogStream from "Common/Server/Utils/Fleet/FleetLogStream";
import logger from "Common/Server/Utils/Logger";
import GlobalProbeReader from "Common/Server/Utils/Probe/GlobalProbeReader";
import { CHECK_IN_LOG_LINES_FIELD } from "Common/Types/Fleet/FleetLog";
import { FleetRole } from "Common/Types/Fleet/FleetRole";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";

/*
 * THE LOG LINES A GLOBAL PROBE'S /alive CARRIES (#12827).
 *
 * A global probe sends the warning and error lines it logged since its
 * last check-in (Probe/Jobs/Alive.ts, Fleet/CheckInLogLineSender), and
 * OneUptime Health > Diagnostic Logs lists them beside the server's own,
 * under the probe's hostname (Fleet/FleetLogStream). Only a global probe's
 * are kept: a project's own probe sends none, and what one sent anyway is
 * dropped - its lines belong to its project.
 *
 * Scheduled, never awaited: /alive is answered as fast as before, and a
 * Postgres or Valkey that cannot be reached only loses the lines.
 */
export default class ProbeCheckInLogLines {
  public static keep(
    probeId: ObjectID | null,
    body: JSONObject | undefined,
  ): void {
    const sent: unknown = body?.[CHECK_IN_LOG_LINES_FIELD];

    if (!probeId || sent === undefined || sent === null) {
      return;
    }

    GlobalProbeReader.isGlobalProbe(probeId)
      .then((isGlobalProbe: boolean): void => {
        if (isGlobalProbe) {
          FleetLogStream.keepSentLines(FleetRole.Probe, sent);
        }
      })
      .catch((err: unknown): void => {
        logger.debug(
          `Could not read whether probe ${probeId.toString()} is a global probe, so the log lines its /alive carried are not kept.`,
        );
        logger.debug(err);
      });
  }
}
