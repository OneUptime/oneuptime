import logger from "Common/Server/Utils/Logger";
import GlobalProbeReader from "Common/Server/Utils/Probe/GlobalProbeReader";
import RaisedLogLevelStore from "Common/Server/Utils/RaisedLogLevelStore";
import { RaisedLogLevelService } from "Common/Types/AdminDashboard/RaisedLogLevel";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";

/*
 * WHAT A PROBE'S /alive IS TOLD OF THE GLOBAL PROBES' RAISED LOG LEVEL
 * (#12835).
 *
 * While a master admin has raised the global probes' log level in OneUptime
 * Health > Diagnostic Logs, a global probe's /alive is answered with the
 * raise, and the probe logs at it until it ends. A project's own probe is
 * told nothing: its project runs it, on its own machines.
 *
 * Whether a probe is a global probe is asked only while a raise holds, and
 * read once for each probe in this process (GlobalProbeReader), so a
 * raise that is not on costs /alive no Postgres work. A read that fails
 * tells the probe nothing, and never fails its /alive.
 */
export default class ProbeRaisedLogLevel {
  public static async answerFor(probeId: ObjectID): Promise<JSONObject> {
    const answer: JSONObject = RaisedLogLevelStore.answerFor(
      RaisedLogLevelService.Probe,
    );

    if (Object.keys(answer).length === 0) {
      return {};
    }

    try {
      return (await GlobalProbeReader.isGlobalProbe(probeId)) ? answer : {};
    } catch (err) {
      logger.debug(
        `Could not read whether probe ${probeId.toString()} is a global probe, so its /alive is not told the global probes' raised log level.`,
      );
      logger.debug(err);
      return {};
    }
  }
}
