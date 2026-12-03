/*
 * A PROBE'S BATCH OF SNMP TRAPS, QUEUED (OneUptime issue #12315).
 *
 * A probe sends the traps it took in the last second or so together (POST
 * /probe/snmp-trap/batch). They are queued as one trap is
 * (addSnmpTrapIngestJob): each pushed onto its sender's list, which its
 * sender's job - one per (probe, sender), deduplicated - works through in
 * order. Batched, the pushes go a sender at a time in one pipeline
 * (SnmpTrapPendingStore.pushMany), and the jobs in one bulk add: these
 * tests hold the grouping, the order, and that nothing is queued for traps
 * that were not stored. Redis and BullMQ stand in here; the real ones are
 * NetworkDevicePollCoalescingRedis's.
 */
jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: {
      addJob: jest.fn(),
      addJobs: jest.fn(),
    },
    QueueName: {
      Telemetry: "Telemetry",
      MonitorIngest: "MonitorIngest",
    },
  };
});

jest.mock("../../FeatureSet/Telemetry/Utils/SnmpTrapPendingStore", () => {
  return {
    __esModule: true,
    default: {
      push: jest.fn(),
      pushMany: jest.fn(),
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

import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import Queue, {
  QueueBulkJobInput,
  QueueName,
} from "Common/Server/Infrastructure/Queue";
import TelemetryQueueService, {
  ProbeIngestJobData,
  TelemetryIngestJobData,
  TelemetryType,
} from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import SnmpTrapPendingStore from "../../FeatureSet/Telemetry/Utils/SnmpTrapPendingStore";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";

interface SenderPush {
  probeId: string;
  sourceIpAddress: string;
  payloads: Array<ProbeIngestJobData>;
}

const PROBE_ID: ObjectID = new ObjectID("12315000-0000-4000-8000-0000000000f1");
const RECEIVED_AT: Date = new Date("2026-12-03T10:00:00.000Z");

const SWITCH_A: string = "10.123.15.1";
const SWITCH_B: string = "10.123.15.2";
const SWITCH_C: string = "10.123.15.3";

const pushMany: Mock<(senders: Array<SenderPush>) => Promise<void>> =
  SnmpTrapPendingStore.pushMany as unknown as Mock<
    (senders: Array<SenderPush>) => Promise<void>
  >;
const push: Mock<(...args: Array<unknown>) => Promise<void>> =
  SnmpTrapPendingStore.push as unknown as Mock<
    (...args: Array<unknown>) => Promise<void>
  >;
const addJobs: Mock<
  (queueName: string, jobs: Array<QueueBulkJobInput>) => Promise<unknown>
> = Queue.addJobs as unknown as Mock<
  (queueName: string, jobs: Array<QueueBulkJobInput>) => Promise<unknown>
>;
const addJob: Mock<(...args: Array<unknown>) => Promise<unknown>> =
  Queue.addJob as unknown as Mock<
    (...args: Array<unknown>) => Promise<unknown>
  >;

// What happened, in order: "push" and "jobs".
let steps: Array<string>;

// A trap as a probe forwards it; its OID's last arc says which one it is.
function trapFrom(
  sourceIpAddress: string | undefined,
  sequence: number,
): JSONObject {
  const trap: JSONObject = {
    trapOid: `1.3.6.1.6.3.1.1.5.${sequence}`,
    snmpVersion: "v2c",
    receivedAt: "2026-12-03T09:59:59.500Z",
    varbinds: [],
  };

  if (sourceIpAddress !== undefined) {
    trap["sourceIpAddress"] = sourceIpAddress;
  }

  return trap;
}

function sequenceOf(payload: ProbeIngestJobData): number {
  const trap: JSONObject = payload.snmpTrap!["snmpTrap"] as JSONObject;
  return Number(String(trap["trapOid"]).split(".").pop());
}

function pushedSenders(): Array<SenderPush> {
  expect(pushMany).toHaveBeenCalledTimes(1);
  return pushMany.mock.calls[0]![0];
}

function queuedJobs(): Array<QueueBulkJobInput> {
  expect(addJobs).toHaveBeenCalledTimes(1);
  return addJobs.mock.calls[0]![1];
}

beforeEach(() => {
  steps = [];
  pushMany.mockReset();
  pushMany.mockImplementation(async (): Promise<void> => {
    steps.push("push");
  });
  addJobs.mockReset();
  addJobs.mockImplementation(async (): Promise<unknown> => {
    steps.push("jobs");
    return [];
  });
  push.mockReset();
  addJob.mockReset();
});

afterEach(() => {
  jest.clearAllMocks();
});

describe("a probe's batch of traps", () => {
  test("is pushed a sender at a time, each sender's traps in the order the probe took them", async () => {
    await TelemetryQueueService.addSnmpTrapIngestJobs({
      probeId: PROBE_ID,
      snmpTraps: [
        trapFrom(SWITCH_A, 1),
        trapFrom(SWITCH_B, 2),
        trapFrom(SWITCH_A, 3),
        trapFrom(SWITCH_C, 4),
        trapFrom(SWITCH_B, 5),
        trapFrom(SWITCH_A, 6),
      ],
      receivedAt: RECEIVED_AT,
    });

    expect(
      pushedSenders().map((sender: SenderPush) => {
        return {
          probeId: sender.probeId,
          sourceIpAddress: sender.sourceIpAddress,
          sequences: sender.payloads.map(sequenceOf),
        };
      }),
    ).toEqual([
      {
        probeId: PROBE_ID.toString(),
        sourceIpAddress: SWITCH_A,
        sequences: [1, 3, 6],
      },
      {
        probeId: PROBE_ID.toString(),
        sourceIpAddress: SWITCH_B,
        sequences: [2, 5],
      },
      {
        probeId: PROBE_ID.toString(),
        sourceIpAddress: SWITCH_C,
        sequences: [4],
      },
    ]);
    // One trap at a time goes another way: not one push per trap here.
    expect(push).not.toHaveBeenCalled();
  });

  test("each trap is pushed as one trap is: the trap alone, the authenticated probe, and when OneUptime received the batch", async () => {
    const trap: JSONObject = trapFrom(SWITCH_A, 1);

    await TelemetryQueueService.addSnmpTrapIngestJobs({
      probeId: PROBE_ID,
      snmpTraps: [trap],
      receivedAt: RECEIVED_AT,
    });

    expect(pushedSenders()[0]!.payloads).toEqual([
      {
        jobType: "snmp-trap",
        snmpTrap: {
          probeId: PROBE_ID.toString(),
          snmpTrap: trap,
        },
        ingestionTimestamp: RECEIVED_AT,
      },
    ]);
  });

  test("makes one job per sender, deduplicated as each trap's always was, in one bulk add to the monitoring queue", async () => {
    await TelemetryQueueService.addSnmpTrapIngestJobs({
      probeId: PROBE_ID,
      snmpTraps: [
        trapFrom(SWITCH_A, 1),
        trapFrom(SWITCH_B, 2),
        trapFrom(SWITCH_A, 3),
        trapFrom(SWITCH_A, 4),
      ],
      receivedAt: RECEIVED_AT,
    });

    expect(addJobs.mock.calls[0]![0]).toBe(QueueName.MonitorIngest);

    const jobs: Array<QueueBulkJobInput> = queuedJobs();

    expect(
      jobs.map((job: QueueBulkJobInput) => {
        return {
          jobName: job.jobName,
          deduplication: job.options?.deduplication,
          sender: (job.data as unknown as TelemetryIngestJobData).probeIngest
            ?.snmpTrapBatch,
          jobType: (job.data as unknown as TelemetryIngestJobData).probeIngest
            ?.jobType,
          type: (job.data as unknown as TelemetryIngestJobData).type,
        };
      }),
    ).toEqual(
      [SWITCH_A, SWITCH_B].map((sourceIpAddress: string) => {
        return {
          jobName: "ProcessTelemetry",
          deduplication: {
            id: TelemetryQueueService.getSnmpTrapDeduplicationId({
              probeId: PROBE_ID.toString(),
              sourceIpAddress: sourceIpAddress,
            }),
            keepLastIfActive: true,
          },
          sender: {
            probeId: PROBE_ID.toString(),
            sourceIpAddress: sourceIpAddress,
          },
          jobType: "snmp-trap-batch",
          type: TelemetryType.ProbeIngest,
        };
      }),
    );
    // Ids of their own: BullMQ refuses two jobs with one id.
    expect(
      new Set(
        jobs.map((job: QueueBulkJobInput): string => {
          return job.jobId;
        }),
      ).size,
    ).toBe(2);
    // Every job by the one bulk add: none on its own.
    expect(addJob).not.toHaveBeenCalled();
  });

  test("the sender's job is the one a single trap from it makes", async () => {
    await TelemetryQueueService.addSnmpTrapIngestJobs({
      probeId: PROBE_ID,
      snmpTraps: [trapFrom(SWITCH_A, 1)],
    });
    await TelemetryQueueService.addSnmpTrapBatchJob({
      probeId: PROBE_ID.toString(),
      sourceIpAddress: SWITCH_A,
    });

    const fromBatch: QueueBulkJobInput = queuedJobs()[0]!;
    const single: Array<unknown> = addJob.mock.calls[0]!;

    expect(single[0]).toBe(QueueName.MonitorIngest);
    expect(single[2]).toBe(fromBatch.jobName);
    expect(
      (single[3] as unknown as TelemetryIngestJobData).probeIngest,
    ).toEqual({
      ...(fromBatch.data as unknown as TelemetryIngestJobData).probeIngest,
      ingestionTimestamp: expect.any(Date),
    });
    expect(single[4]).toEqual({
      skipExistenceCheck: true,
      deduplication: fromBatch.options?.deduplication,
    });
  });

  test("is stored before any job is added: every job that runs finds its traps", async () => {
    await TelemetryQueueService.addSnmpTrapIngestJobs({
      probeId: PROBE_ID,
      snmpTraps: [trapFrom(SWITCH_A, 1), trapFrom(SWITCH_B, 2)],
    });

    expect(steps).toEqual(["push", "jobs"]);
  });

  test("traps that could not be stored get no job, and the batch fails: the probe is answered 503 and sends it again", async () => {
    pushMany.mockRejectedValueOnce(
      new Error(
        "Redis is not connected, so waiting SNMP traps cannot be stored or read.",
      ),
    );

    await expect(
      TelemetryQueueService.addSnmpTrapIngestJobs({
        probeId: PROBE_ID,
        snmpTraps: [trapFrom(SWITCH_A, 1)],
      }),
    ).rejects.toThrow("Redis is not connected");

    expect(addJobs).not.toHaveBeenCalled();
  });

  test("jobs that could not be added fail the batch too", async () => {
    addJobs.mockRejectedValueOnce(new Error("Valkey OOM"));

    await expect(
      TelemetryQueueService.addSnmpTrapIngestJobs({
        probeId: PROBE_ID,
        snmpTraps: [trapFrom(SWITCH_A, 1)],
      }),
    ).rejects.toThrow("Valkey OOM");
  });

  test("a trap with no source address is queued on its own, as one is, beside the senders' jobs", async () => {
    await TelemetryQueueService.addSnmpTrapIngestJobs({
      probeId: PROBE_ID,
      snmpTraps: [
        trapFrom(undefined, 1),
        trapFrom(SWITCH_A, 2),
        trapFrom("   ", 3),
      ],
      receivedAt: RECEIVED_AT,
    });

    expect(
      pushedSenders().map((sender: SenderPush): string => {
        return sender.sourceIpAddress;
      }),
    ).toEqual([SWITCH_A]);

    const jobs: Array<QueueBulkJobInput> = queuedJobs();
    const alone: Array<ProbeIngestJobData> = jobs
      .map((job: QueueBulkJobInput): ProbeIngestJobData => {
        return (job.data as unknown as TelemetryIngestJobData).probeIngest!;
      })
      .filter((data: ProbeIngestJobData): boolean => {
        return data.jobType === "snmp-trap";
      });

    expect(jobs).toHaveLength(3);
    expect(alone.map(sequenceOf)).toEqual([1, 3]);
    for (const data of alone) {
      expect(data.snmpTrap!["probeId"]).toBe(PROBE_ID.toString());
      expect(data.ingestionTimestamp).toEqual(RECEIVED_AT);
    }
    // Not deduplicated: there is no sender to key them by.
    expect(
      jobs
        .filter((job: QueueBulkJobInput): boolean => {
          return !job.options?.deduplication;
        })
        .map((job: QueueBulkJobInput): string => {
          return job.jobId.replace(/-\d+-.*$/, "");
        }),
    ).toEqual(["probe-snmp-trap", "probe-snmp-trap"]);
  });

  test("an empty batch queues nothing", async () => {
    await TelemetryQueueService.addSnmpTrapIngestJobs({
      probeId: PROBE_ID,
      snmpTraps: [],
    });

    expect(pushMany).not.toHaveBeenCalled();
    expect(addJobs).not.toHaveBeenCalled();
  });

  test("fifty traps of a storm from one switch cost one push and one job", async () => {
    await TelemetryQueueService.addSnmpTrapIngestJobs({
      probeId: PROBE_ID,
      snmpTraps: Array.from(
        { length: 50 },
        (_value: unknown, index: number) => {
          return trapFrom(SWITCH_A, index + 1);
        },
      ),
    });

    expect(pushedSenders()).toHaveLength(1);
    expect(pushedSenders()[0]!.payloads.map(sequenceOf)).toEqual(
      Array.from({ length: 50 }, (_value: unknown, index: number): number => {
        return index + 1;
      }),
    );
    expect(queuedJobs()).toHaveLength(1);
  });
});
