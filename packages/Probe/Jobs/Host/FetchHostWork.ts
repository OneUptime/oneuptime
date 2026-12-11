import {
  HasRegisterProbeKey,
  PROBE_API_REQUEST_TIMEOUT_IN_MS,
  PROBE_INGEST_URL,
} from "../../Config";
import HostCollectorRouter from "../../Utils/Host/HostCollectorRouter";
import ProbeAPIRequest from "../../Utils/ProbeAPIRequest";
import ProbeCronJitter, {
  PROBE_CRON_JITTER_10S_MAX_MS,
} from "../../Utils/ProbeCronJitter";
import ProbePendingWorkGate from "../../Utils/ProbePendingWorkGate";
import ProbeUploadBody, {
  ProbeUpload,
  ProbeUploadCompression,
} from "../../Utils/ProbeUploadBody";
import ServerBusy from "../../Utils/ServerBusy";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPMethod from "Common/Types/API/HTTPMethod";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import HostCollectionErrorCode from "Common/Types/HostCollection/HostCollectionErrorCode";
import {
  HOST_COLLECTION_MAX_PAYLOAD_BYTES,
  HOST_PROBE_COLLECTION_CONCURRENCY,
  HostCollectionJob,
  HostCollectionReport,
  HostConnectionTestJob,
  HostConnectionTestReport,
  HostProbeWorkResponse,
} from "Common/Types/HostCollection/HostProbeCollection";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import { ProbePendingWorkFeature } from "Common/Types/Probe/ProbePendingWork";
import API from "Common/Utils/API";
import { EVERY_TEN_SECONDS } from "Common/Utils/CronTime";
import { IsBillingEnabled } from "Common/Server/EnvironmentConfig";
import BasicCron, { runBasicCronJobNow } from "Common/Server/Utils/BasicCron";
import logger from "Common/Server/Utils/Logger";

/*
 * Probe work loop for agentless host monitoring (#13571):
 *
 *   1. Poll POST /probe/host/work every 10s (gated by ProbePendingWorkGate and
 *      woken immediately on dashboard connection tests or newly added hosts).
 *   2. Collect each claimed host via HostCollectorRouter (SSH, WinRM, SNMP,
 *      Redfish) up to HOST_PROBE_COLLECTION_CONCURRENCY concurrently, and
 *      upload gzipped OTLP metrics + summary to POST /probe/host/collection.
 *   3. Execute each claimed connection test immediately and post results to
 *      POST /probe/host/test.
 *
 * Credentials exist only in probe memory for the duration of the poll and are
 * never written to disk or logged. Global probes on a billing-enabled Cloud
 * deployment never ask for host collection work.
 */

export const HOST_REPORT_UPLOAD_TIMEOUT_IN_MS: number = 5 * 60 * 1000;

const HOST_WORK: string = "Host collections";
const HOST_WORK_JOB_NAME: string = "Probe:HostWork";

const runningCollections: Map<string, Promise<void>> = new Map();
const runningTests: Set<string> = new Set();

let isFetchInProgress: boolean = false;

export interface FetchHostWorkDependencies {
  collect: (job: HostCollectionJob) => Promise<HostCollectionReport>;
  test: (job: HostConnectionTestJob) => Promise<HostConnectionTestReport>;
}

const DEFAULT_DEPENDENCIES: FetchHostWorkDependencies = {
  collect: (job: HostCollectionJob): Promise<HostCollectionReport> => {
    return HostCollectorRouter.collect(job);
  },
  test: (job: HostConnectionTestJob): Promise<HostConnectionTestReport> => {
    return HostCollectorRouter.test(job);
  },
};

export function resetHostWorkState(): void {
  isFetchInProgress = false;
  runningCollections.clear();
  runningTests.clear();
}

export function getRunningHostIds(): Array<string> {
  return Array.from(runningCollections.keys());
}

export async function waitForRunningHostCollections(): Promise<void> {
  await Promise.all(Array.from(runningCollections.values()));
}

function describeRejection(result: HTTPErrorResponse): string {
  return (
    `HTTP ${result.statusCode}` + (result.message ? ` - ${result.message}` : "")
  );
}

export async function fetchHostWork(): Promise<HostProbeWorkResponse> {
  const url: URL = URL.fromString(PROBE_INGEST_URL.toString()).addRoute(
    "/probe/host/work",
  );

  const empty: HostProbeWorkResponse = { collections: [], tests: [] };

  if (ServerBusy.isBackingOff(HOST_WORK)) {
    return empty;
  }

  try {
    const result: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.fetch<JSONObject>({
        method: HTTPMethod.POST,
        url: url,
        data: {
          ...ProbeAPIRequest.getDefaultRequestBody(),
          runningHostIds: getRunningHostIds(),
        },
        headers: {},
        options: ProbeAPIRequest.getDefaultRequestOptions(url),
      });

    if (ServerBusy.isBusyAnswer(result)) {
      ServerBusy.note(HOST_WORK, result);
      return empty;
    }

    if (result instanceof HTTPErrorResponse) {
      logger.warn(
        `Agentless host work request failed: ${describeRejection(result)}.`,
      );
      return empty;
    }

    const body: JSONObject = (result.data as JSONObject) || {};

    return {
      collections: (
        (Array.isArray(body["collections"])
          ? body["collections"]
          : []) as JSONArray
      ).map((job: unknown): HostCollectionJob => {
        return job as HostCollectionJob;
      }),
      tests: (
        (Array.isArray(body["tests"]) ? body["tests"] : []) as JSONArray
      ).map((job: unknown): HostConnectionTestJob => {
        return job as HostConnectionTestJob;
      }),
    };
  } catch (err) {
    logger.error("Error fetching agentless host work");
    logger.error(err);
    return empty;
  }
}

export async function postHostCollectionReport(
  report: HostCollectionReport,
): Promise<boolean> {
  const url: URL = URL.fromString(PROBE_INGEST_URL.toString()).addRoute(
    "/probe/host/collection",
  );

  let effectiveReport: HostCollectionReport = report;

  if (
    report.succeeded &&
    Array.isArray(report.resourceMetrics) &&
    report.resourceMetrics.length > 0
  ) {
    const payloadSize: number = Buffer.byteLength(
      JSON.stringify(report.resourceMetrics),
      "utf8",
    );

    if (payloadSize > HOST_COLLECTION_MAX_PAYLOAD_BYTES) {
      effectiveReport = {
        hostId: report.hostId,
        settingsVersion: report.settingsVersion,
        succeeded: false,
        collectedAt: report.collectedAt,
        durationMs: report.durationMs,
        errorCode: HostCollectionErrorCode.PayloadTooLarge,
        errorMessage: `Host metrics payload (${payloadSize} bytes) exceeded the maximum allowed size (${HOST_COLLECTION_MAX_PAYLOAD_BYTES} bytes).`,
      };
    }
  }

  try {
    const upload: ProbeUpload = await ProbeUploadBody.encode(
      {
        ...ProbeAPIRequest.getDefaultRequestBody(),
        ...(effectiveReport as unknown as JSONObject),
      },
      ProbeUploadCompression.Always,
    );

    const result: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.fetch<JSONObject>({
        method: HTTPMethod.POST,
        url: url,
        data: upload.data,
        headers: upload.headers,
        options: {
          ...ProbeAPIRequest.getDefaultRequestOptions(url, {
            timeout: Math.max(
              PROBE_API_REQUEST_TIMEOUT_IN_MS,
              HOST_REPORT_UPLOAD_TIMEOUT_IN_MS,
            ),
          }),
          maxBodyLength: Infinity,
        },
      });

    if (result instanceof HTTPErrorResponse) {
      logger.warn(
        `Agentless host collection report for ${effectiveReport.hostId} was not accepted: ${describeRejection(result)}.`,
      );
      return false;
    }

    const answer: JSONObject = (result.data as JSONObject) || {};

    if (answer["accepted"] === false) {
      logger.warn(
        `Agentless host collection report for ${effectiveReport.hostId} was not accepted: ${String(
          answer["reason"] || "no reason given",
        )}`,
      );
      return false;
    }

    return true;
  } catch (err) {
    logger.error(
      `Error reporting agentless host collection for ${effectiveReport.hostId}`,
    );
    logger.error(err);
    return false;
  }
}

export async function postHostTestReport(
  report: HostConnectionTestReport,
): Promise<boolean> {
  const url: URL = URL.fromString(PROBE_INGEST_URL.toString()).addRoute(
    "/probe/host/test",
  );

  try {
    const result: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.fetch<JSONObject>({
        method: HTTPMethod.POST,
        url: url,
        data: {
          ...ProbeAPIRequest.getDefaultRequestBody(),
          ...(report as unknown as JSONObject),
        },
        headers: {},
        options: ProbeAPIRequest.getDefaultRequestOptions(url),
      });

    if (result instanceof HTTPErrorResponse) {
      logger.warn(
        `Agentless host connection test report ${report.hostConnectionTestId} was not accepted: ${describeRejection(result)}.`,
      );
      return false;
    }

    return (result.data as JSONObject)?.["accepted"] !== false;
  } catch (err) {
    logger.error(
      `Error reporting agentless host connection test ${report.hostConnectionTestId}`,
    );
    logger.error(err);
    return false;
  }
}

function startCollection(
  job: HostCollectionJob,
  dependencies: FetchHostWorkDependencies,
): void {
  if (runningCollections.has(job.hostId)) {
    return;
  }

  const done: Promise<void> = (async (): Promise<void> => {
    try {
      const report: HostCollectionReport = await dependencies.collect(job);

      logger.debug(
        `Agentless host collection for ${job.hostName || job.hostId}: ${
          report.succeeded ? "succeeded" : "failed"
        }${report.errorCode ? ` (${report.errorCode})` : ""} in ${report.durationMs} ms.`,
      );

      await postHostCollectionReport(report);
    } catch (err) {
      logger.error(err);
      await postHostCollectionReport({
        hostId: job.hostId,
        settingsVersion: job.settingsVersion,
        succeeded: false,
        collectedAt: new Date().toISOString(),
        durationMs: 0,
        errorCode: HostCollectionErrorCode.Unknown,
        errorMessage: `The probe hit an unexpected error: ${
          err instanceof Error ? err.message : String(err)
        }`,
      });
    } finally {
      runningCollections.delete(job.hostId);
    }
  })();

  runningCollections.set(job.hostId, done);
}

async function runTest(
  job: HostConnectionTestJob,
  dependencies: FetchHostWorkDependencies,
): Promise<void> {
  if (runningTests.has(job.hostConnectionTestId)) {
    return;
  }

  runningTests.add(job.hostConnectionTestId);

  try {
    let report: HostConnectionTestReport;

    try {
      report = await dependencies.test(job);
    } catch (err) {
      logger.error(err);
      report = {
        hostConnectionTestId: job.hostConnectionTestId,
        succeeded: false,
        durationMs: 0,
        errorCode: HostCollectionErrorCode.Unknown,
        errorMessage: `The probe hit an unexpected error: ${
          err instanceof Error ? err.message : String(err)
        }`,
      };
    }

    await postHostTestReport(report);
  } finally {
    runningTests.delete(job.hostConnectionTestId);
  }
}

export async function runHostWorkTick(
  dependencies: FetchHostWorkDependencies = DEFAULT_DEPENDENCIES,
): Promise<void> {
  if (isFetchInProgress) {
    logger.debug("Previous agentless host work request is still in flight.");
    return;
  }

  isFetchInProgress = true;

  let work: HostProbeWorkResponse;

  try {
    work = await fetchHostWork();
  } finally {
    isFetchInProgress = false;
  }

  for (const job of work.collections) {
    if (runningCollections.size >= HOST_PROBE_COLLECTION_CONCURRENCY) {
      logger.warn(
        `Agentless host collection for ${job.hostId} skipped: ${HOST_PROBE_COLLECTION_CONCURRENCY} collections are already running.`,
      );
      continue;
    }

    startCollection(job, dependencies);
  }

  for (const job of work.tests) {
    runTest(job, dependencies).catch((err: Error) => {
      logger.error(err);
    });
  }
}

/*
 * Global probes of the hosted, billing-enabled OneUptime Cloud product never
 * receive customer host credentials (only customer-deployed custom probes or
 * self-hosted probes do).
 */
export function isHostCollectionAllowedOnThisProbe(data: {
  isAutoRegisteredGlobalProbe: boolean;
  isBillingEnabled: boolean;
}): boolean {
  return !(data.isAutoRegisteredGlobalProbe && data.isBillingEnabled);
}

const InitJob: VoidFunction = (): void => {
  if (
    !isHostCollectionAllowedOnThisProbe({
      isAutoRegisteredGlobalProbe: HasRegisterProbeKey,
      isBillingEnabled: IsBillingEnabled,
    })
  ) {
    logger.info(
      "Agentless host collection is off on this probe: a global probe of a billing-enabled instance never receives host credentials.",
    );
    return;
  }

  BasicCron({
    jobName: HOST_WORK_JOB_NAME,
    options: {
      schedule: EVERY_TEN_SECONDS,
      runOnStartup: true,
      jitterMs: ProbeCronJitter.getOffsetMs(
        HOST_WORK_JOB_NAME,
        PROBE_CRON_JITTER_10S_MAX_MS,
      ),
    },
    runFunction: async () => {
      if (
        !ProbePendingWorkGate.shouldPoll(
          ProbePendingWorkFeature.HostCollection,
          {
            hasLocalWork: runningCollections.size > 0 || runningTests.size > 0,
          },
        )
      ) {
        return;
      }

      ProbePendingWorkGate.markPolled(ProbePendingWorkFeature.HostCollection);

      try {
        await runHostWorkTick();
      } catch (err) {
        logger.error("Agentless host work tick failed");
        logger.error(err);
      }
    },
  });

  ProbePendingWorkGate.setWaker(
    ProbePendingWorkFeature.HostCollection,
    (): void => {
      runBasicCronJobNow(HOST_WORK_JOB_NAME).catch(() => {});
    },
  );
};

export default InitJob;
