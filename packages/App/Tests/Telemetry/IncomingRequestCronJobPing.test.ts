/*
 * A PING TO A CRON JOB MONITOR'S HEARTBEAT URL IS FOLDED INTO ITS RUN STATE
 * BEFORE THE MONITOR IS EVALUATED.
 *
 * A Cron Job monitor is sent to the same /heartbeat/<key> URL an Incoming
 * Request monitor is, with /start, /success or /fail at its end and an
 * optional ?exitCode=. The endpoint queues what the ping said; the worker
 * records it on the monitor (CronJobPing.record) at the time it arrived and
 * evaluates the request with the run state that came of it. A plain
 * heartbeat URL is a success. An Incoming Request monitor's request is
 * evaluated as it always was, with no run state.
 */

jest.mock("Common/Server/Utils/Monitor/MonitorResource", () => {
  return {
    __esModule: true,
    default: {
      monitorResource: jest.fn(() => {
        return Promise.resolve({});
      }),
    },
  };
});

jest.mock("Common/Server/Utils/Monitor/CronJobPing", () => {
  return {
    __esModule: true,
    default: {
      record: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/MonitorService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: jest.fn(),
      findOneById: jest.fn(),
      // The key's lookup, by its value, through findOneBy above (#9012).
      findOneByPresentedKey: (
        jest.requireActual("./Helpers/PresentedKeyByValue") as {
          default: unknown;
        }
      ).default,
    },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
      trace: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Monitor/IncomingRequestReceivedAtStore", () => {
  type ActualStore = {
    default: { getReceivedAtAsOf: (receivedAt: Date, checkedAt: Date) => Date };
  };

  const actual: ActualStore = jest.requireActual(
    "Common/Server/Utils/Monitor/IncomingRequestReceivedAtStore",
  ) as ActualStore;

  return {
    __esModule: true,
    default: {
      track: jest.fn((input: { receivedAt: Date }) => {
        return Promise.resolve(new Date(input.receivedAt));
      }),
      getReceivedAtAsOf: actual.default.getReceivedAtAsOf,
    },
  };
});

// Every request counts here: the secret requirement has suites of its own.
jest.mock("Common/Server/Utils/Monitor/IncomingRequestSecretGate", () => {
  return {
    __esModule: true,
    default: {
      decideInWorker: async (data: {
        requestHeaders?: Record<string, string> | undefined;
      }): Promise<{
        verdict: string;
        isRefused: boolean;
        requestHeaders: Record<string, string>;
      }> => {
        return {
          verdict: "NotRequired",
          isRefused: false,
          requestHeaders: data.requestHeaders || {},
        };
      },
    },
  };
});

import { processIncomingRequestFromQueue } from "../../FeatureSet/Telemetry/Jobs/IncomingRequestIngest/ProcessIncomingRequestIngest";
import { IncomingRequestIngestJobData } from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import MonitorResourceUtil from "Common/Server/Utils/Monitor/MonitorResource";
import CronJobPing from "Common/Server/Utils/Monitor/CronJobPing";
import MonitorService from "Common/Server/Services/MonitorService";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import CronJobRunState, {
  CronJobPingEvent,
  CronJobRunResult,
} from "Common/Types/Monitor/CronJobMonitor/CronJobRunState";
import IncomingMonitorRequest from "Common/Types/Monitor/IncomingMonitor/IncomingMonitorRequest";
import MonitorType from "Common/Types/Monitor/MonitorType";
import ObjectID from "Common/Types/ObjectID";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";

const SECRET_KEY: string = "c4a7dddd-17c4-4b4f-9a3b-3c6ff1a1a2ee";
const MONITOR_ID: string = "c4a7e45f-ceea-467a-9575-1b0d0d3e7a9c";
const PROJECT_ID: string = "c4a70b8a-9c15-4f8b-a1d2-7e5f4c3b2a19";
const RECEIVED_AT: string = "2026-07-27T10:00:00.000Z";

const RECORDED_STATE: CronJobRunState = {
  lastStartedAt: "2026-07-27T09:59:00.000Z",
  lastFinishedAt: RECEIVED_AT,
  lastResult: CronJobRunResult.Success,
  lastExitCode: 0,
  lastDurationInSeconds: 60,
  isRunning: false,
};

const monitorResource: jest.Mock =
  MonitorResourceUtil.monitorResource as unknown as jest.Mock;
const record: jest.Mock = CronJobPing.record as unknown as jest.Mock;
const findOneBy: jest.Mock = MonitorService.findOneBy as unknown as jest.Mock;

function activeMonitor(monitorType: MonitorType): Monitor {
  const row: Monitor = new Monitor();
  row._id = MONITOR_ID;
  row.projectId = new ObjectID(PROJECT_ID);
  row.monitorType = monitorType;
  row.isArchived = false;
  row.disableActiveMonitoring = false;
  row.disableActiveMonitoringBecauseOfManualIncident = false;
  row.disableActiveMonitoringBecauseOfScheduledMaintenanceEvent = false;
  return row;
}

// As the worker sees a job: the JSON the queue stored.
function job(
  ping: Partial<
    Pick<IncomingRequestIngestJobData, "cronJobEvent" | "exitCode">
  > = {},
): IncomingRequestIngestJobData {
  return {
    secretKey: SECRET_KEY,
    requestHeaders: {},
    requestBody: "backup done" as never,
    requestMethod: "POST",
    ingestionTimestamp: RECEIVED_AT as unknown as Date,
    ...ping,
  };
}

async function evaluated(
  data: IncomingRequestIngestJobData,
): Promise<IncomingMonitorRequest> {
  await processIncomingRequestFromQueue(data);

  expect(monitorResource).toHaveBeenCalledTimes(1);

  return monitorResource.mock.calls[0]![0] as IncomingMonitorRequest;
}

beforeEach(() => {
  jest.clearAllMocks();
  (record as any).mockResolvedValue(RECORDED_STATE);
});

describe("a ping to a Cron Job monitor", () => {
  beforeEach(() => {
    findOneBy.mockResolvedValue(activeMonitor(MonitorType.CronJob) as never);
  });

  test("is recorded on the monitor, then evaluated with the run state it left", async () => {
    const request: IncomingMonitorRequest = await evaluated(
      job({ cronJobEvent: CronJobPingEvent.Success, exitCode: 0 }),
    );

    expect(record).toHaveBeenCalledTimes(1);
    expect(record).toHaveBeenCalledWith({
      monitorId: new ObjectID(MONITOR_ID),
      event: CronJobPingEvent.Success,
      receivedAt: new Date(RECEIVED_AT),
      exitCode: 0,
    });
    expect(request.cronJobEvent).toBe(CronJobPingEvent.Success);
    expect(request.exitCode).toBe(0);
    expect(request.cronJobRunState).toEqual(RECORDED_STATE);

    // Recorded before it is evaluated: the criteria judge the run it ended.
    expect(record.mock.invocationCallOrder[0]!).toBeLessThan(
      monitorResource.mock.invocationCallOrder[0]!,
    );
  });

  test.each([CronJobPingEvent.Start, CronJobPingEvent.Fail])(
    "a %s ping is recorded as what it said",
    async (event: CronJobPingEvent) => {
      await evaluated(job({ cronJobEvent: event, exitCode: 3 }));

      expect(record).toHaveBeenCalledWith(
        expect.objectContaining({ event: event, exitCode: 3 }),
      );
    },
  );

  test("a plain heartbeat URL is a success with no exit code", async () => {
    const request: IncomingMonitorRequest = await evaluated(job());

    expect(record).toHaveBeenCalledWith(
      expect.objectContaining({
        event: CronJobPingEvent.Success,
        exitCode: undefined,
      }),
    );
    expect(request.cronJobEvent).toBe(CronJobPingEvent.Success);
  });
});

describe("a request to an Incoming Request monitor", () => {
  beforeEach(() => {
    findOneBy.mockResolvedValue(
      activeMonitor(MonitorType.IncomingRequest) as never,
    );
  });

  test("is evaluated as before, with no run state", async () => {
    const request: IncomingMonitorRequest = await evaluated(job());

    expect(record).not.toHaveBeenCalled();
    expect(request.cronJobRunState).toBeUndefined();
    expect(request.cronJobEvent).toBeUndefined();
  });
});
