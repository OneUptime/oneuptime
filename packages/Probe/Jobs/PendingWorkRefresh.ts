import { PROBE_INGEST_URL } from "../Config";
import ProbeAPIRequest from "../Utils/ProbeAPIRequest";
import ProbeCronJitter, {
  PROBE_CRON_JITTER_10S_MAX_MS,
} from "../Utils/ProbeCronJitter";
import ProbePendingWorkGate from "../Utils/ProbePendingWorkGate";
import ServerBusy from "../Utils/ServerBusy";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPMethod from "Common/Types/API/HTTPMethod";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import { PROBE_PENDING_WORK_REFRESH_ROUTE } from "Common/Types/Probe/ProbePendingWork";
import API from "Common/Utils/API";
import { EVERY_TEN_SECONDS } from "Common/Utils/CronTime";
import BasicCron from "Common/Server/Utils/BasicCron";
import logger from "Common/Server/Utils/Logger";

/*
 * FRESH PENDING-WORK HINTS BETWEEN HEARTBEATS (OneUptime issue #12300).
 *
 * The hints that let an idle probe skip its polls come with /alive, once a
 * minute, so work created from the dashboard - a Test Monitor, a ping, a
 * packet capture, a connection test - waited for the heartbeat, then for
 * the feature's fallback poll: up to a minute, five for a connection test.
 * The server marks the feature pending when such work is created, and a
 * server that says how often (`pendingWorkRefreshInMs`, ten seconds) is
 * asked for its hints that often here: one request, answered from Redis
 * alone, for every feature at once - not a poll of each feature, which is
 * the claim SQL the hints spare. A feature whose hint turns to "work" has
 * its job woken at once (ProbePendingWorkGate.setWaker), so such work is
 * picked up within about ten seconds.
 *
 * Asked only while the probe holds hints - without them every feature
 * polls at every tick anyway - and only of a server that said it has the
 * route; a 404 stops it until /alive says so again. A failed or busy
 * answer keeps the hints the probe has: they go stale, and the probe fails
 * open, as they always have.
 */
export const PENDING_WORK_REFRESH_JOB_NAME: string = "Probe:PendingWorkRefresh";

const PENDING_WORK: string = "pending work";

// Exported for tests: one refresh, exactly as the cron runs it.
export async function refreshPendingWork(): Promise<void> {
  if (!ProbePendingWorkGate.shouldRefresh()) {
    return;
  }

  // The server asked this probe to wait (ServerBusy): it asks later.
  if (ServerBusy.isBackingOff(PENDING_WORK)) {
    return;
  }

  ProbePendingWorkGate.markRefreshAsked();

  const url: URL = URL.fromString(PROBE_INGEST_URL.toString()).addRoute(
    PROBE_PENDING_WORK_REFRESH_ROUTE,
  );

  let result: HTTPResponse<JSONObject> | HTTPErrorResponse;

  try {
    result = await API.fetch<JSONObject>({
      method: HTTPMethod.POST,
      url: url,
      data: ProbeAPIRequest.getDefaultRequestBody(),
      headers: {},
      options: ProbeAPIRequest.getDefaultRequestOptions(url),
    });
  } catch (err) {
    // The heartbeat says when the server cannot be reached: not every 10s.
    logger.debug("Could not refresh the pending-work hints.");
    logger.debug(err);
    return;
  }

  if (ServerBusy.isBusyAnswer(result)) {
    ServerBusy.note(PENDING_WORK, result);
    return;
  }

  if (result instanceof HTTPErrorResponse || !result.isSuccess()) {
    if (result.statusCode === 404) {
      ProbePendingWorkGate.stopRefreshing();
    }

    logger.debug(
      `Could not refresh the pending-work hints: HTTP ${result.statusCode}.`,
    );
    return;
  }

  ProbePendingWorkGate.updateFromAliveResponse(result.data);
}

const InitJob: VoidFunction = (): void => {
  BasicCron({
    jobName: PENDING_WORK_REFRESH_JOB_NAME,
    options: {
      schedule: EVERY_TEN_SECONDS,
      runOnStartup: false,
      jitterMs: ProbeCronJitter.getOffsetMs(
        PENDING_WORK_REFRESH_JOB_NAME,
        PROBE_CRON_JITTER_10S_MAX_MS,
      ),
    },
    runFunction: refreshPendingWork,
  });
};

export default InitJob;
