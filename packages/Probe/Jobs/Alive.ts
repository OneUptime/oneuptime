import {
  HOSTNAME,
  HasRegisterProbeKey,
  ONEUPTIME_BASE_URL,
  PROBE_HOST_IP_ADDRESSES,
  PROBE_INGEST_URL,
} from "../Config";
import Register from "../Services/Register";
import ProbeAPIRequest from "../Utils/ProbeAPIRequest";
import ProbeClockCheck from "../Utils/ProbeClockCheck";
import ProbeSelfMonitoring from "../Utils/ProbeSelfMonitoring";
import ProbeCronJitter, {
  PROBE_CRON_JITTER_1M_MAX_MS,
} from "../Utils/ProbeCronJitter";
import ProbePendingWorkGate from "../Utils/ProbePendingWorkGate";
import ProbeReadiness from "../Utils/ProbeReadiness";
import ProbeRecentProblems from "../Utils/ProbeRecentProblems";
import {
  collectProbeReplicaDiagnostics,
  getProbeInstanceId,
} from "../Utils/ProbeReplicaDiagnosticsCollector";
import { listInterfaceAddresses } from "../Utils/PacketCapture/NetworkInterfaces";
import URL from "Common/Types/API/URL";
import API from "Common/Utils/API";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import LocalCache from "Common/Server/Infrastructure/LocalCache";
import BasicCron from "Common/Server/Utils/BasicCron";
import CheckInLogLineSender from "Common/Server/Utils/Fleet/CheckInLogLineSender";
import logger from "Common/Server/Utils/Logger";
import { applyRaisedLogLevel } from "Common/Server/Utils/RaisedLogLevel";
import { readRaisedLogLevelFromAnswer } from "Common/Types/AdminDashboard/RaisedLogLevel";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONObject } from "Common/Types/JSON";
import ProbeInterfaceAddressesUtil, {
  PROBE_INTERFACE_ADDRESSES_FIELD,
} from "Common/Types/Probe/ProbeInterfaceAddresses";
import { PROBE_REPLICA_DIAGNOSTICS_FIELD } from "Common/Types/Probe/ProbeReplicaDiagnostics";

/*
 * node-cron fires every tick regardless of whether the previous run
 * finished, so without this guard a heartbeat that is stuck waiting on a
 * slow server stacks a brand-new hung request every minute (each pinning a
 * socket) until the process is restarted. One in-flight heartbeat at a time;
 * a skipped tick just means the next one reports slightly later.
 */
let isAliveCheckInProgress: boolean = false;

// Exported for tests: lets a wedged-state test reset between cases.
export function resetAliveCheckInProgress(): void {
  isAliveCheckInProgress = false;
}

/*
 * What the heartbeat says of this probe's own addresses (#10429): the
 * addresses on its network interfaces and, for a probe without host
 * networking, those it is told are its host's (PROBE_HOST_IP_ADDRESSES,
 * #10633), as OneUptime keeps them (Types/Probe/ProbeInterfaceAddresses).
 * OneUptime keeps them on the probe, so Security Events knows the probe's
 * device polls, discovery sweeps and port checks for its own work and does
 * not report them as scans. Nothing when the interfaces cannot be read: the
 * heartbeat goes out regardless, and OneUptime keeps what it had - the
 * host's addresses alone would replace the interfaces' it kept.
 */
export function readInterfaceAddressesForCheckIn(
  hostAddresses: ReadonlyArray<string> = PROBE_HOST_IP_ADDRESSES,
): JSONObject {
  try {
    return {
      [PROBE_INTERFACE_ADDRESSES_FIELD]: ProbeInterfaceAddressesUtil.forCheckIn(
        {
          interfaceAddresses: listInterfaceAddresses(),
          hostAddresses,
        },
      ),
    };
  } catch (err) {
    logger.debug("Could not list this probe's network interface addresses.");
    logger.debug(err);
    return {};
  }
}

/*
 * Compact per-replica self-diagnostics sent with every heartbeat (#12026):
 * config batching, slot utilization, batcher drops, event-loop drift, memory,
 * and ICMP/Playwright capability checks. Best-effort: never blocks or breaks
 * the heartbeat.
 */
export function readDiagnosticsForCheckIn(): JSONObject {
  try {
    return {
      [PROBE_REPLICA_DIAGNOSTICS_FIELD]:
        collectProbeReplicaDiagnostics() as unknown as JSONObject,
    };
  } catch (err) {
    logger.debug("Could not collect probe replica diagnostics for check-in.");
    logger.debug(err);
    return {};
  }
}

/*
 * The warnings and errors a global probe logged since its last check-in
 * the server answered (#12827), which OneUptime Health > Diagnostic Logs
 * lists beside the server's own, under this probe's hostname. A project's
 * own probe - one without REGISTER_PROBE_KEY - sends none: its lines stay
 * on its project's machines. Nothing when there are none.
 */
export function readLogLinesForCheckIn(
  isGlobalProbe: boolean = HasRegisterProbeKey,
): JSONObject {
  if (!isGlobalProbe) {
    return {};
  }

  return CheckInLogLineSender.read(HOSTNAME);
}

/*
 * What went wrong on this probe since the last check-in OneUptime answered
 * (#12964): the warnings and errors it logged, the times it could not reach
 * OneUptime and where its requests stalled, and the settings it started
 * with (Utils/ProbeRecentProblems), for its page. Nothing when there is
 * nothing new, or PROBE_SEND_RECENT_LOGS is false.
 */
export function readRecentProblemsForCheckIn(): JSONObject {
  return ProbeRecentProblems.readForCheckIn({
    instanceId: getProbeInstanceId(),
    hostname: HOSTNAME,
  });
}

// Exported for tests: one heartbeat tick, exactly as the cron runs it.
export async function checkAliveAndReport(): Promise<void> {
  if (isAliveCheckInProgress) {
    logger.warn(
      "Previous alive check is still in progress. Skipping this tick.",
    );
    return;
  }

  isAliveCheckInProgress = true;

  try {
    logger.debug("Checking if probe is alive...");

    const probeId: string | undefined = LocalCache.getString(
      "PROBE",
      "PROBE_ID",
    );

    if (!probeId) {
      logger.warn(
        "Probe is not registered yet. Skipping alive check. Trying to register probe again...",
      );
      await Register.registerProbe();
      return;
    }

    logger.debug("Probe ID: " + probeId.toString());

    const aliveUrl: URL = URL.fromString(PROBE_INGEST_URL.toString()).addRoute(
      "/alive",
    );

    const sentAtMs: number = Date.now();

    const result: HTTPResponse<JSONObject> = await API.post({
      url: aliveUrl,
      data: {
        ...ProbeAPIRequest.getDefaultRequestBody(),
        ...readInterfaceAddressesForCheckIn(),
        ...readDiagnosticsForCheckIn(),
        ...readLogLinesForCheckIn(),
        ...readRecentProblemsForCheckIn(),
      },
      options: ProbeAPIRequest.getDefaultRequestOptions(aliveUrl),
    });

    // Whether this probe's clock agrees with OneUptime's (#12967).
    ProbeClockCheck.check({
      headers: result.headers,
      sentAtMs: sentAtMs,
      answeredAtMs: Date.now(),
    });

    if (result.isSuccess()) {
      // What it carried is sent: the next check-in carries what is newer.
      ProbeRecentProblems.markCheckInAnswered();
      ProbePendingWorkGate.updateFromAliveResponse(result.data);
      /*
       * The level to log at, as the server says now (#12835): one a master
       * admin raised for the global probes, or LOG_LEVEL.
       */
      applyRaisedLogLevel(readRaisedLogLevelFromAnswer(result.data));
      // The server has the log lines it carried: the next sends newer ones.
      CheckInLogLineSender.markSent();
      /*
       * Whether to send this probe's own telemetry to the project that
       * watches OneUptime, as the server says now (#12833).
       */
      ProbeSelfMonitoring.applyAliveAnswer({
        answer: result.data,
        baseUrl: ONEUPTIME_BASE_URL.toString(),
      });
      ProbeReadiness.markAliveSuccess();
      logger.debug("Probe update sent to server successfully.");
    } else {
      ProbeReadiness.markAliveFailure(`HTTP ${result.statusCode}`);
      logger.error("Failed to send probe update to server.");
    }
  } catch (err) {
    ProbeReadiness.markAliveFailure(
      err instanceof Error ? err.message : String(err),
    );
    throw err;
  } finally {
    isAliveCheckInProgress = false;
  }
}

const InitJob: VoidFunction = (): void => {
  BasicCron({
    jobName: "Basic:Alive",
    options: {
      schedule: EVERY_MINUTE,
      runOnStartup: false,
      jitterMs: ProbeCronJitter.getOffsetMs(
        "Basic:Alive",
        PROBE_CRON_JITTER_1M_MAX_MS,
      ),
    },
    runFunction: checkAliveAndReport,
  });
};

export default InitJob;
