import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * Every telemetry job's inserts merge across jobs (#11545). The low-volume
 * types - profiles, syslog, fluent logs, security events, Kubernetes cost -
 * used to run inside a per-job runWithInsertDedup scope, which gave each of
 * their fan-in submissions a "<jobId>:<table>:<chunk>" token and so an
 * INSERT of its own. Since #11536 no async insert carries a token, so the
 * scope only split their statements; it is gone, and they merge as traces,
 * logs and metrics always did.
 *
 * Through the real worker handler (captured by mocking QueueWorker
 * .getWorker), with each type's ingest service standing in by handing its
 * job's rows to a real TelemetryFanInWriter: two jobs of a type go out as
 * one INSERT, under the writer's minted per-batch token.
 */

let capturedHandler: ((job: unknown) => Promise<void>) | null = null;

jest.mock("Common/Server/Infrastructure/QueueWorker", () => {
  return {
    __esModule: true,
    default: {
      getWorker: (
        _name: unknown,
        handler: (job: unknown) => Promise<void>,
      ): void => {
        capturedHandler = handler;
      },
    },
  };
});

const processProfilesFromQueue: jest.Mock = jest.fn();
jest.mock(
  "../../FeatureSet/Telemetry/Services/OtelProfilesIngestService",
  () => {
    return {
      __esModule: true,
      default: { processProfilesFromQueue },
    };
  },
);

const processSyslogFromQueue: jest.Mock = jest.fn();
jest.mock("../../FeatureSet/Telemetry/Services/SyslogIngestService", () => {
  return {
    __esModule: true,
    default: { processSyslogFromQueue },
  };
});

const processFluentLogsFromQueue: jest.Mock = jest.fn();
jest.mock("../../FeatureSet/Telemetry/Services/FluentLogsIngestService", () => {
  return {
    __esModule: true,
    default: { processFluentLogsFromQueue },
  };
});

const processSecurityEventsFromQueue: jest.Mock = jest.fn();
jest.mock(
  "../../FeatureSet/Telemetry/Services/SecurityEventsIngestService",
  () => {
    return {
      __esModule: true,
      default: { processSecurityEventsFromQueue },
    };
  },
);

const processKubernetesCostFromQueue: jest.Mock = jest.fn();
jest.mock(
  "../../FeatureSet/Telemetry/Services/KubernetesCostIngestService",
  () => {
    return {
      __esModule: true,
      default: { processFromQueue: processKubernetesCostFromQueue },
    };
  },
);

const deleteBody: jest.Mock = jest.fn();
jest.mock("../../FeatureSet/Telemetry/Utils/TelemetryBodyStore", () => {
  return {
    __esModule: true,
    default: { deleteBody, readBody: jest.fn(), storeBody: jest.fn() },
  };
});

jest.mock(
  "isolated-vm",
  () => {
    const Isolate: jest.Mock = jest.fn();
    const Reference: jest.Mock = jest.fn();
    const Callback: jest.Mock = jest.fn();
    const ExternalCopy: jest.Mock = jest
      .fn()
      .mockImplementation((value: unknown) => {
        return {
          copyInto: jest.fn(() => {
            return value;
          }),
        };
      });

    return {
      __esModule: true,
      default: {
        Isolate,
        Reference,
        Callback,
        ExternalCopy,
      },
      Isolate,
      Reference,
      Callback,
      ExternalCopy,
    };
  },
  { virtual: true },
);

// Importing the module registers the worker via the mocked QueueWorker.
import "../../FeatureSet/Telemetry/Jobs/TelemetryIngest/ProcessTelemetry";
import { TelemetryType } from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import OtelPayloadDecoder from "../../FeatureSet/Telemetry/Utils/OtelPayloadDecoder";
import {
  FanInInsertTarget,
  FanInSubmitResult,
  TelemetryFanInWriter,
} from "Common/Server/Utils/Telemetry/TelemetryFanInWriter";
import { JSONObject } from "Common/Types/JSON";

const PROJECT_ID: string = "11111111-1111-1111-1111-111111111111";

type InsertCall = [
  Array<JSONObject>,
  { dedupToken?: string | undefined; clickhouseSettings?: JSONObject },
];

interface LowVolumeType {
  type: TelemetryType;
  table: string;
  service: jest.Mock;
  // The job's data as the queue holds it, but its type.
  data: (job: number) => JSONObject;
}

const LOW_VOLUME_TYPES: Array<LowVolumeType> = [
  {
    type: TelemetryType.Profiles,
    table: "ProfileItemV1",
    service: processProfilesFromQueue,
    data: (job: number): JSONObject => {
      return {
        bodyKey: `telemetry:body:profiles-${job}`,
        bodyFormat: "json",
        bodyEncoding: "none",
        productType: "Profiles",
        requestHeaders: {},
      };
    },
  },
  {
    type: TelemetryType.Syslog,
    table: "LogItemV3",
    service: processSyslogFromQueue,
    data: (job: number): JSONObject => {
      return {
        requestBody: { message: `<34>1 host sshd - - line ${job}` },
        requestHeaders: {},
      };
    },
  },
  {
    type: TelemetryType.FluentLogs,
    table: "LogItemV3",
    service: processFluentLogsFromQueue,
    data: (job: number): JSONObject => {
      return {
        requestBody: { log: `fluent line ${job}` },
        requestHeaders: {},
      };
    },
  },
  {
    type: TelemetryType.SecurityEvents,
    table: "SecurityEventItemV1",
    service: processSecurityEventsFromQueue,
    data: (job: number): JSONObject => {
      return {
        requestBody: { events: [{ id: `event-${job}` }] },
        requestHeaders: {},
      };
    },
  },
  {
    type: TelemetryType.KubernetesCostIngest,
    table: "KubernetesCostAllocationItemV1",
    service: processKubernetesCostFromQueue,
    data: (job: number): JSONObject => {
      return {
        kubernetesCostIngest: {
          projectId: PROJECT_ID,
          costPayload: { clusterName: `cluster-${job}`, allocations: [] },
        },
      };
    },
  },
];

function jobOf(lowVolume: LowVolumeType, job: number): unknown {
  return {
    id: `${lowVolume.type}-${PROJECT_ID}-${job}-abc`,
    name: "ProcessTelemetry",
    attemptsMade: 0,
    data: {
      type: lowVolume.type,
      projectId: PROJECT_ID,
      ...lowVolume.data(job),
    },
  };
}

describe("ProcessTelemetry: every type's inserts merge across jobs", () => {
  let writer: TelemetryFanInWriter;
  let target: FanInInsertTarget & { insertJsonRows: jest.Mock };

  beforeEach(() => {
    for (const lowVolume of LOW_VOLUME_TYPES) {
      lowVolume.service.mockReset();
    }
    deleteBody.mockClear();

    jest
      .spyOn(OtelPayloadDecoder, "decodeFromQueue")
      .mockResolvedValue({ resourceProfiles: [] } as never);

    /*
     * A writer that inserts once two submissions wait - the two jobs' - and
     * never on its timer, so whether they share an INSERT is the writer's
     * grouping alone.
     */
    writer = new TelemetryFanInWriter({
      maxBatchRows: 1000,
      maxWaitMs: 60_000,
      flushAtSubmissions: 2,
      maxConcurrentInserts: 4,
      maxPendingRows: 10_000,
      retryMaxAttempts: 1,
      retryBaseDelayMs: 1,
      retryMaxDelayMs: 1,
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("the worker handler was registered/captured", () => {
    expect(typeof capturedHandler).toBe("function");
  });

  test.each(LOW_VOLUME_TYPES)(
    "two $type jobs' rows go out as one INSERT, under the writer's minted token",
    async (lowVolume: LowVolumeType) => {
      target = {
        model: { tableName: lowVolume.table },
        insertJsonRows: jest.fn(async (): Promise<void> => {}),
      } as unknown as FanInInsertTarget & { insertJsonRows: jest.Mock };

      // Each job hands the writer its rows, as its ingest service does.
      let job: number = 0;
      lowVolume.service.mockImplementation(async (): Promise<void> => {
        const own: number = job++;
        const submitted: FanInSubmitResult = await writer.submit(target, [
          { job: own, row: 0 },
          { job: own, row: 1 },
        ]);
        await submitted.flushed;
      });

      await Promise.all([
        capturedHandler!(jobOf(lowVolume, 1)),
        capturedHandler!(jobOf(lowVolume, 2)),
      ]);

      expect(lowVolume.service).toHaveBeenCalledTimes(2);

      // One statement for both jobs, not one a job.
      expect(target.insertJsonRows).toHaveBeenCalledTimes(1);

      const [rows, options] = target.insertJsonRows.mock
        .calls[0] as unknown as InsertCall;

      expect(
        rows.map((row: JSONObject): string => {
          return `${row["job"]}:${row["row"]}`;
        }),
      ).toEqual(["0:0", "0:1", "1:0", "1:1"]);

      // The batch's own label, never a job's.
      expect(options.dedupToken).toMatch(
        new RegExp(`^fanin:${lowVolume.table}:`),
      );
      expect(options.dedupToken).not.toContain(PROJECT_ID);
      // Async, as every fan-in insert is: ClickHouse never sees the label.
      expect(options.clickhouseSettings?.["async_insert"]).toBe(1);
    },
  );

  test("a job whose merged INSERT is refused fails with the others in it, so BullMQ retries each", async () => {
    const lowVolume: LowVolumeType = LOW_VOLUME_TYPES[1]!;
    target = {
      model: { tableName: lowVolume.table },
      insertJsonRows: jest.fn(async (): Promise<void> => {
        throw Object.assign(new Error("Code: 60. Table does not exist"), {
          code: "60",
        });
      }),
    } as unknown as FanInInsertTarget & { insertJsonRows: jest.Mock };

    lowVolume.service.mockImplementation(async (): Promise<void> => {
      const submitted: FanInSubmitResult = await writer.submit(target, [
        { row: 0 },
      ]);
      await submitted.flushed;
    });

    const outcomes: Array<PromiseSettledResult<void>> =
      await Promise.allSettled([
        capturedHandler!(jobOf(lowVolume, 1)),
        capturedHandler!(jobOf(lowVolume, 2)),
      ]);

    expect(target.insertJsonRows).toHaveBeenCalledTimes(1);
    expect(
      outcomes.map((outcome: PromiseSettledResult<void>): string => {
        return outcome.status;
      }),
    ).toEqual(["rejected", "rejected"]);
  });
});
