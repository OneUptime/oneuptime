import ProbeRaisedLogLevel from "./ProbeRaisedLogLevel";
import logger from "Common/Server/Utils/Logger";
import SelfMonitoringWatcher from "Common/Server/Utils/SelfMonitoring/SelfMonitoringWatcher";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { toSelfMonitoringProbeAnswer } from "Common/Types/SelfMonitoring/SelfMonitoring";

/*
 * WHAT A PROBE'S /alive IS TOLD OF MONITOR THIS ONEUPTIME (#12833).
 *
 * While a master admin has it on (Admin Dashboard > Settings), a global
 * probe's /alive is answered with the ingestion key to send its own
 * metrics, traces and logs with, to the project that watches OneUptime;
 * once it is off, with nothing, and the probe stops sending. A project's
 * own probe is never told: its project runs it, on its own machines, and
 * the key writes to OneUptime's own project.
 *
 * The key is the one this process sends its own with
 * (SelfMonitoringWatcher), so /alive does no work of its own while it is
 * off. Whether a probe is a global probe is read as for the raised log
 * level (ProbeRaisedLogLevel.isGlobalProbe): once for each probe in this
 * process. A read that fails tells the probe nothing, and never fails its
 * /alive.
 */
export default class ProbeSelfMonitoring {
  public static async answerFor(probeId: ObjectID): Promise<JSONObject> {
    const ingestionKey: string | null = SelfMonitoringWatcher.getIngestionKey();

    if (!ingestionKey) {
      return {};
    }

    try {
      return (await ProbeRaisedLogLevel.isGlobalProbe(probeId))
        ? toSelfMonitoringProbeAnswer(ingestionKey)
        : {};
    } catch (err) {
      logger.debug(
        `Could not read whether probe ${probeId.toString()} is a global probe, so its /alive is not told to send its own telemetry.`,
      );
      logger.debug(err);
      return {};
    }
  }
}
