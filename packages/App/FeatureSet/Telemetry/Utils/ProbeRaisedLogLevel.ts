import ProbeService from "Common/Server/Services/ProbeService";
import logger from "Common/Server/Utils/Logger";
import RaisedLogLevelStore from "Common/Server/Utils/RaisedLogLevelStore";
import Probe from "Common/Models/DatabaseModels/Probe";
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
 * Whether a probe is a global probe is read from Postgres only while a
 * raise holds, or when a probe sends the log lines only a global probe
 * sends (#12827, ProbeCheckInLogLines), once for each probe in this
 * process - a probe never becomes one, nor stops being one - so /alive has
 * no Postgres work otherwise. A read that fails tells the probe nothing,
 * and never fails its /alive.
 */

// The most probes remembered; past it, they are read again.
const MAX_REMEMBERED_PROBES: number = 10000;

const isGlobalByProbeId: Map<string, boolean> = new Map();

export default class ProbeRaisedLogLevel {
  public static async answerFor(probeId: ObjectID): Promise<JSONObject> {
    const answer: JSONObject = RaisedLogLevelStore.answerFor(
      RaisedLogLevelService.Probe,
    );

    if (Object.keys(answer).length === 0) {
      return {};
    }

    try {
      return (await ProbeRaisedLogLevel.isGlobalProbe(probeId)) ? answer : {};
    } catch (err) {
      logger.debug(
        `Could not read whether probe ${probeId.toString()} is a global probe, so its /alive is not told the global probes' raised log level.`,
      );
      logger.debug(err);
      return {};
    }
  }

  // Forget what was read: for tests.
  public static forget(): void {
    isGlobalByProbeId.clear();
  }

  /*
   * Whether a probe is a global probe, read once for each probe in this
   * process. Also what decides whether a probe's /alive is told to send its
   * own telemetry to the project that watches OneUptime
   * (ProbeSelfMonitoring, #12833), whether the warnings and errors it
   * sends are kept and it is listed as a running process
   * (ProbeCheckInLogLines, #12827; ProbeCheckInProcess, #12796), and
   * whether a check it made over TCP port 80, as it cannot ping, keeps what
   * its ICMP self-check found (ProcessProbeIngest, #13049).
   */
  public static async isGlobalProbe(probeId: ObjectID): Promise<boolean> {
    const key: string = probeId.toString();
    const known: boolean | undefined = isGlobalByProbeId.get(key);

    if (known !== undefined) {
      return known;
    }

    const probe: Probe | null = await ProbeService.findOneById({
      id: probeId,
      select: { _id: true, isGlobalProbe: true },
      props: { isRoot: true },
    });
    const isGlobal: boolean = probe?.isGlobalProbe === true;

    if (isGlobalByProbeId.size >= MAX_REMEMBERED_PROBES) {
      isGlobalByProbeId.clear();
    }

    isGlobalByProbeId.set(key, isGlobal);

    return isGlobal;
  }
}
