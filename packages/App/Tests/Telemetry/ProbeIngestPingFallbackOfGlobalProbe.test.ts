/*
 * A Ping or IP check a probe made over TCP port 80, as it cannot ping, is
 * kept with what the probe's ICMP self-check found only when the probe is
 * one of a project's own (#13049).
 *
 * A global probe is no project's: the server's operator runs it, and it
 * checks the monitors of every project that picks it. Its self-check is
 * for the server's admins, in OneUptime Health, so its result is kept
 * without it and marked as a global probe's, for a monitor's check and a
 * monitor test's alike, and the API never hands it to a project. Whether
 * the probe is a global probe is read once for each probe
 * (ProbeRaisedLogLevel.isGlobalProbe, spied on here). A read that fails
 * keeps the result all the same, without the self-check and saying nothing
 * of whose it is. A result with no fallback asks nothing.
 *
 * MonitorResource and MonitorTestService are mocked, as in
 * ProcessProbeIngestReportingProbe.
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

jest.mock("Common/Server/Services/MonitorTestService", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Services/MonitorTestService",
  ) as Record<string, unknown>;

  return {
    __esModule: true,
    MONITOR_TEST_NOT_HANDED_TO_PROBE_MESSAGE:
      actual["MONITOR_TEST_NOT_HANDED_TO_PROBE_MESSAGE"],
    default: {
      findOneById: jest.fn(() => {
        return Promise.resolve(null);
      }),
      mergeStepProbeResponse: jest.fn(),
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

import { processProbeFromQueue } from "../../FeatureSet/Telemetry/Jobs/ProbeIngest/ProcessProbeIngest";
import { ProbeIngestJobData } from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import ProbeRaisedLogLevel from "../../FeatureSet/Telemetry/Utils/ProbeRaisedLogLevel";
import MonitorResourceUtil from "Common/Server/Utils/Monitor/MonitorResource";
import MonitorTestService from "Common/Server/Services/MonitorTestService";
import logger from "Common/Server/Utils/Logger";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import PingFallback, {
  PingFallbackCause,
} from "Common/Types/Probe/PingFallback";
import ProbeMonitorResponse from "Common/Types/Probe/ProbeMonitorResponse";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import { Mock, SpyInstance } from "jest-mock";

type AnyMock = Mock<(...args: Array<any>) => any>;

const monitorResource: AnyMock =
  MonitorResourceUtil.monitorResource as unknown as AnyMock;

const mergeStepProbeResponse: AnyMock =
  MonitorTestService.mergeStepProbeResponse as unknown as AnyMock;

const warnMock: AnyMock = logger.warn as unknown as AnyMock;

const SENDER: string = "4b6d8f0a-2c3e-4a5b-9d7f-1e3a5c7e9b11";
const TEST_ID: string = "7d9f1b3c-5e2a-4c6d-8b0f-2a4c6e8a0d22";
const STEP_ID: string = "1a3c5e7b-9d2f-4e4a-8c6b-3d5f7b9d1e33";

// What a global probe without CAP_NET_RAW says of its ICMP self-check.
const SELF_CHECK: string =
  "ICMP ping lacks CAP_NET_RAW / raw socket privileges (Operation not permitted). Grant CAP_NET_RAW or configure net.ipv4.ping_group_range to enable native ICMP monitoring.";

const SENT: JSONObject = {
  port: 80,
  cause: PingFallbackCause.NoIcmpOnProbe,
  reason: SELF_CHECK,
};

const GLOBAL_PROBES: PingFallback = {
  port: 80,
  cause: PingFallbackCause.NoIcmpOnProbe,
  reason: "",
  isGlobalProbe: true,
};

function asJson(id: string): JSONObject {
  return JSON.parse(JSON.stringify(new ObjectID(id))) as JSONObject;
}

// A Ping check as a probe that cannot ping puts it on the wire.
function wireResult(pingFallback?: JSONObject): JSONObject {
  return {
    monitorId: asJson("9b1d3f5a-7c2e-4e6a-8d0c-4f6a8c0e2b44"),
    projectId: asJson("2e4a6c8d-0f1b-4d3e-9a5c-6b8d0f2a4c55"),
    monitorStepId: asJson(STEP_ID),
    probeId: asJson(SENDER),
    isOnline: false,
    failureCause: "connect ECONNREFUSED 10.0.0.1:80",
    responseTimeInMs: 0,
    monitoredAt: "2026-12-07T10:00:00.000Z",
    ...(pingFallback ? { pingFallback: pingFallback } : {}),
  };
}

// A job as the probe ingest route queues it, read back from Redis.
function job(
  jobType: "probe-response" | "monitor-test",
  result: JSONObject,
): ProbeIngestJobData {
  return JSON.parse(
    JSON.stringify({
      jobType: jobType,
      testId: jobType === "monitor-test" ? TEST_ID : undefined,
      ingestionTimestamp: new Date("2026-12-07T10:00:01.000Z"),
      probeMonitorResponse: {
        probeId: SENDER,
        probeMonitorResponse: result,
      },
    }),
  ) as ProbeIngestJobData;
}

// The check MonitorResource was handed to keep.
function keptCheck(): ProbeMonitorResponse {
  expect(monitorResource).toHaveBeenCalledTimes(1);

  return monitorResource.mock.calls[0]![0] as ProbeMonitorResponse;
}

let isGlobalProbe: SpyInstance<typeof ProbeRaisedLogLevel.isGlobalProbe>;

beforeEach(() => {
  monitorResource.mockClear();
  mergeStepProbeResponse.mockReset();
  mergeStepProbeResponse.mockResolvedValue(true as never);
  warnMock.mockClear();
  isGlobalProbe = jest
    .spyOn(ProbeRaisedLogLevel, "isGlobalProbe")
    .mockResolvedValue(true);
});

afterEach(() => {
  isGlobalProbe.mockRestore();
});

describe("a check a probe made over TCP port 80, as it is kept", () => {
  it("from a global probe, leaves its self-check out and says it is a global probe's", async () => {
    await processProbeFromQueue(job("probe-response", wireResult(SENT)));

    const check: ProbeMonitorResponse = keptCheck();

    expect(check.pingFallback).toEqual(GLOBAL_PROBES);
    expect(JSON.stringify(check)).not.toContain("CAP_NET_RAW");
    expect(isGlobalProbe).toHaveBeenCalledTimes(1);
    expect(isGlobalProbe.mock.calls[0]![0].toString()).toBe(SENDER);
  });

  it("from a project's own probe, keeps its self-check as the probe wrote it", async () => {
    isGlobalProbe.mockResolvedValue(false);

    await processProbeFromQueue(job("probe-response", wireResult(SENT)));

    expect(keptCheck().pingFallback).toEqual(SENT);
  });

  it("from a probe that marks it a global probe's itself, is not taken at its word", async () => {
    isGlobalProbe.mockResolvedValue(false);

    await processProbeFromQueue(
      job("probe-response", wireResult({ ...SENT, isGlobalProbe: true })),
    );

    expect(keptCheck().pingFallback).toEqual(SENT);
  });

  it("whose probe cannot be told, is kept without its self-check, and says nothing of whose it is", async () => {
    isGlobalProbe.mockRejectedValue(new Error("Connection terminated"));

    await processProbeFromQueue(job("probe-response", wireResult(SENT)));

    expect(keptCheck().pingFallback).toEqual({
      port: 80,
      cause: PingFallbackCause.NoIcmpOnProbe,
      reason: "",
    });
    expect(warnMock).toHaveBeenCalledTimes(1);
    expect(warnMock.mock.calls[0]![0]).toBe(
      `Could not read whether probe ${SENDER} is a global probe, so its check over TCP port 80 is kept without what its ICMP self-check found.`,
    );
    expect(warnMock.mock.calls[0]![1]).toEqual({ probeId: SENDER });
  });

  it("for a monitor test, from a global probe, leaves its self-check out too", async () => {
    await processProbeFromQueue(job("monitor-test", wireResult(SENT)));

    expect(mergeStepProbeResponse).toHaveBeenCalledTimes(1);

    const written: JSONObject = mergeStepProbeResponse.mock
      .calls[0]![0] as JSONObject;
    const step: JSONObject = (
      written["monitorStepProbeResponse"] as JSONObject
    )[STEP_ID] as JSONObject;

    expect(step["pingFallback"]).toEqual(GLOBAL_PROBES);
    expect(JSON.stringify(written)).not.toContain("CAP_NET_RAW");
  });

  it("a real ping asks nothing of the probe", async () => {
    await processProbeFromQueue(job("probe-response", wireResult()));

    expect(keptCheck().pingFallback).toBeUndefined();
    expect(isGlobalProbe).not.toHaveBeenCalled();
  });
});
