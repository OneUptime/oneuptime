import { afterEach, describe, expect, jest, test } from "@jest/globals";
import Telemetry from "Common/Server/Utils/Telemetry";
import {
  SELF_MONITORING_PROBE_ANSWER_FIELD,
  toSelfMonitoringProbeAnswer,
} from "Common/Types/SelfMonitoring/SelfMonitoring";
import type { SpyInstance } from "jest-mock";
import ProbeSelfMonitoring, {
  getProbeSelfMonitoringEndpoint,
} from "../../Utils/ProbeSelfMonitoring";

/*
 * A GLOBAL PROBE SENDS ITS OWN TELEMETRY WHILE ONEUPTIME MONITORS ITSELF
 * (#12833): to OneUptime's OTLP endpoint at the address the probe reaches
 * OneUptime at, with the key its /alive answer holds; an answer without the
 * key stops it.
 */

afterEach(() => {
  jest.restoreAllMocks();
});

describe("where a probe sends its own telemetry", () => {
  test.each([
    ["https://oneuptime.example.com", "https://oneuptime.example.com/otlp"],
    ["https://oneuptime.example.com/", "https://oneuptime.example.com/otlp"],
    // PROBE_INGEST_URL, with its path.
    [
      "https://oneuptime.example.com/probe-ingest",
      "https://oneuptime.example.com/otlp",
    ],
    [
      "https://oneuptime.example.com/probe-ingest/",
      "https://oneuptime.example.com/otlp",
    ],
    // The cluster's own address, as the Helm chart and Docker Compose set it.
    ["http://oneuptime-nginx:80", "http://oneuptime-nginx:80/otlp"],
    ["http://ingress:7849/", "http://ingress:7849/otlp"],
    // OneUptime served under a path.
    [
      "https://example.com/oneuptime/probe-ingest",
      "https://example.com/oneuptime/otlp",
    ],
  ])("%s: %s", (baseUrl: string, endpoint: string) => {
    expect(getProbeSelfMonitoringEndpoint(baseUrl)).toBe(endpoint);
  });
});

describe("what a probe does with its /alive answer", () => {
  const applied: () => Array<unknown> = (): Array<unknown> => {
    return (
      Telemetry.applySelfMonitoring as unknown as SpyInstance<
        typeof Telemetry.applySelfMonitoring
      >
    ).mock.calls.map((call: Array<unknown>) => {
      return call[0];
    });
  };

  test("sends with the key it is told, and stops when it is told none", () => {
    jest.spyOn(Telemetry, "applySelfMonitoring").mockResolvedValue(undefined);

    ProbeSelfMonitoring.applyAliveAnswer({
      answer: { pendingWork: {}, ...toSelfMonitoringProbeAnswer("the-key") },
      baseUrl: "https://oneuptime.example.com/probe-ingest",
    });
    ProbeSelfMonitoring.applyAliveAnswer({
      answer: { pendingWork: {} },
      baseUrl: "https://oneuptime.example.com/probe-ingest",
    });

    expect(applied()).toEqual([
      {
        endpoint: "https://oneuptime.example.com/otlp",
        ingestionKey: "the-key",
      },
      null,
    ]);
  });

  test("an answer from an older server, or of another shape, stops it", () => {
    jest.spyOn(Telemetry, "applySelfMonitoring").mockResolvedValue(undefined);

    for (const answer of [
      undefined,
      {},
      "ok",
      { [SELF_MONITORING_PROBE_ANSWER_FIELD]: "the-key" },
    ]) {
      ProbeSelfMonitoring.applyAliveAnswer({
        answer,
        baseUrl: "https://oneuptime.example.com",
      });
    }

    expect(applied()).toEqual([null, null, null, null]);
  });

  test("never holds up the heartbeat: the switch is made in the background", () => {
    jest
      .spyOn(Telemetry, "applySelfMonitoring")
      .mockReturnValue(new Promise<void>(() => {}));

    expect(() => {
      ProbeSelfMonitoring.applyAliveAnswer({
        answer: toSelfMonitoringProbeAnswer("the-key"),
        baseUrl: "https://oneuptime.example.com",
      });
    }).not.toThrow();
  });
});
