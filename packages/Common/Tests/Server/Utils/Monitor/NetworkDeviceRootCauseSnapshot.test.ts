/*
 * The evaluator's import chain pulls the native isolated-vm addon
 * (MonitorCriteriaEvaluator -> VMAPI -> VMRunner). Nothing under test here
 * touches the sandbox, so stub the module out before importing the evaluator.
 */
jest.mock("isolated-vm", () => {
  return {};
});

import { describe, expect, test } from "@jest/globals";
import MonitorCriteriaEvaluator from "../../../../Server/Utils/Monitor/MonitorCriteriaEvaluator";
import DataToProcess from "../../../../Server/Utils/Monitor/DataToProcess";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import MonitorStep from "../../../../Types/Monitor/MonitorStep";
import MonitorType from "../../../../Types/Monitor/MonitorType";
import PingMonitorResponse from "../../../../Types/Monitor/PingMonitor/PingMonitorResponse";
import ProbeMonitorResponse from "../../../../Types/Probe/ProbeMonitorResponse";
import SnmpMonitorResponse from "../../../../Types/Monitor/SnmpMonitor/SnmpMonitorResponse";
import ObjectID from "../../../../Types/ObjectID";
import { MarkdownText } from "../../../../Utils/Markdown/FeedMarkdown";
import MonitorRootCauseWording from "../../../../Utils/Monitor/MonitorRootCauseWording";
import {
  ProbeFailureCause,
  writeProbeFailureCause,
} from "../../../../Utils/Monitor/ProbeFailureCauses";
import { readRootCausePercent } from "../../../../Utils/Monitor/RootCauseFacts";
import { NO_BREAK_SPACE } from "../../../../Types/NoBreakSpaces";
import {
  DASHBOARD_LANGUAGES,
  dashboardTranslator,
  readDashboardLocale,
} from "../../../Helpers/DashboardLocales";
import { withoutIsolateMarks } from "../../../Helpers/IsolateMarks";

type EvaluatorPrivate = {
  buildRootCauseContext: (input: {
    dataToProcess: DataToProcess;
    monitorStep: MonitorStep;
    monitor: Monitor;
  }) => Promise<MarkdownText | null>;
};

const Evaluator: EvaluatorPrivate =
  MonitorCriteriaEvaluator as unknown as EvaluatorPrivate;

function plain(text: string): string {
  return withoutIsolateMarks(text).split(NO_BREAK_SPACE).join(" ");
}

function makeMonitor(monitorType: MonitorType): Monitor {
  const monitor: Monitor = new Monitor();
  monitor.monitorType = monitorType;
  return monitor;
}

function makeProbeResponse(
  overrides: Partial<ProbeMonitorResponse> = {},
): ProbeMonitorResponse {
  return {
    projectId: ObjectID.generate(),
    monitorId: ObjectID.generate(),
    monitorStepId: ObjectID.generate(),
    probeId: ObjectID.generate(),
    failureCause: "",
    monitoredAt: new Date("2026-12-01T14:08:48.241Z"),
    isOnline: true,
    ...overrides,
  };
}

function makeSnmpResponse(
  overrides: Partial<SnmpMonitorResponse> = {},
): SnmpMonitorResponse {
  return {
    isOnline: true,
    responseTimeInMs: 2429,
    failureCause: "",
    oidResponses: [],
    ...overrides,
  };
}

function makePingResponse(
  overrides: Partial<PingMonitorResponse> = {},
): PingMonitorResponse {
  return {
    packetsSent: 5,
    packetsReceived: 5,
    packetLossPercent: 0,
    avgRoundTripTimeInMs: 54,
    isReachable: true,
    ...overrides,
  };
}

describe("Network Device Root Cause Response Snapshot (#11880)", () => {
  test("labels SNMP walk duration separately from ICMP ping RTT and packet loss", async () => {
    const response: ProbeMonitorResponse = makeProbeResponse({
      isOnline: true,
      responseTimeInMs: 2429,
      snmpResponse: makeSnmpResponse({ responseTimeInMs: 2429 }),
      pingResponse: makePingResponse({
        isReachable: true,
        avgRoundTripTimeInMs: 54,
        packetLossPercent: 0,
      }),
    });

    const context: MarkdownText | null = await Evaluator.buildRootCauseContext({
      dataToProcess: response,
      monitorStep: new MonitorStep(),
      monitor: makeMonitor(MonitorType.NetworkDevice),
    });

    const rendered: string = context?.toString() || "";
    expect(rendered).toContain("**Response Snapshot**");
    expect(rendered).toContain("- SNMP Response Time: 2429 ms");
    expect(rendered).not.toContain("- Response Time: 2429 ms");
    expect(rendered).toContain("- ICMP Reachability: Reachable");
    expect(rendered).toContain("- ICMP Response Time: 54.00 ms");
    expect(rendered).toContain("- Packet Loss: 0%");
  });

  test("omits SNMP Response Time for ping-only network devices without an SNMP walk", async () => {
    const response: ProbeMonitorResponse = makeProbeResponse({
      isOnline: true,
      responseTimeInMs: undefined,
      snmpResponse: undefined,
      pingResponse: makePingResponse({
        isReachable: true,
        avgRoundTripTimeInMs: 12.5,
        packetLossPercent: 12.5,
      }),
    });

    const context: MarkdownText | null = await Evaluator.buildRootCauseContext({
      dataToProcess: response,
      monitorStep: new MonitorStep(),
      monitor: makeMonitor(MonitorType.NetworkDevice),
    });

    const rendered: string = context?.toString() || "";
    expect(rendered).not.toContain("- SNMP Response Time:");
    expect(rendered).not.toContain("- Response Time:");
    expect(rendered).toContain("- ICMP Reachability: Reachable");
    expect(rendered).toContain("- ICMP Response Time: 12.50 ms");
    expect(rendered).toContain("- Packet Loss: 12.5%");
  });

  test("shows Ping Error when ICMP failed separately from SNMP and deduplicates matching top-level causes", () => {
    const pingError: string = writeProbeFailureCause(
      ProbeFailureCause.PingIcmpNotUsable,
      { detail: "Operation not permitted" },
    );

    const distinctLines: Array<string> =
      MonitorCriteriaEvaluator.getNetworkDevicePingResponseDetails(
        makePingResponse({
          isReachable: false,
          packetsReceived: 0,
          packetLossPercent: 100,
          avgRoundTripTimeInMs: undefined,
          failureCause: pingError,
        }),
        "",
      ).map(String);

    expect(distinctLines).toEqual([
      "- ICMP Reachability: Unreachable",
      "- Packet Loss: 100%",
      `- Ping Error: ${pingError}`,
    ]);

    const deduplicatedLines: Array<string> =
      MonitorCriteriaEvaluator.getNetworkDevicePingResponseDetails(
        makePingResponse({
          isReachable: false,
          packetsReceived: 0,
          packetLossPercent: 100,
          avgRoundTripTimeInMs: undefined,
          failureCause: pingError,
        }),
        pingError,
      ).map(String);

    expect(deduplicatedLines).toEqual([
      "- ICMP Reachability: Unreachable",
      "- Packet Loss: 100%",
    ]);
  });

  test("keeps generic Response Time label unchanged for non-NetworkDevice monitors", async () => {
    const response: ProbeMonitorResponse = makeProbeResponse({
      isOnline: true,
      responseTimeInMs: 42,
      pingResponse: makePingResponse(),
    });

    const context: MarkdownText | null = await Evaluator.buildRootCauseContext({
      dataToProcess: response,
      monitorStep: new MonitorStep(),
      monitor: makeMonitor(MonitorType.Ping),
    });

    const rendered: string = context?.toString() || "";
    expect(rendered).toContain("- Response Time: 42.00 ms");
    expect(rendered).not.toContain("- SNMP Response Time:");
    expect(rendered).not.toContain("- ICMP Reachability:");
  });

  test("readRootCausePercent accepts only canonical 0..100 percentages written by the engine", () => {
    expect(readRootCausePercent("0%")).toBe(0);
    expect(readRootCausePercent("12.5%")).toBe(12.5);
    expect(readRootCausePercent("33.33%")).toBe(33.33);
    expect(readRootCausePercent("100%")).toBe(100);

    for (const invalid of [
      "-1%",
      "101%",
      "12.50%",
      "0.0%",
      "12.345%",
      "50 %",
      "fast",
    ]) {
      expect({ invalid, parsed: readRootCausePercent(invalid) }).toEqual({
        invalid,
        parsed: null,
      });
    }
  });

  test("translates all Network Device Response Snapshot labels and figures across Dashboard locales", () => {
    const pingError: string = writeProbeFailureCause(
      ProbeFailureCause.PingIcmpNotUsable,
      { detail: "EPERM" },
    );
    const snapshot: string = [
      "**Response Snapshot**",
      "- SNMP Response Time: 2429 ms",
      "- ICMP Reachability: Unreachable",
      "- ICMP Response Time: 54.00 ms",
      "- Packet Loss: 12.5%",
      `- Ping Error: ${pingError}`,
    ].join("\n");

    // English stays byte-for-byte identical.
    expect(
      MonitorRootCauseWording.wordRootCause({
        rootCause: snapshot,
        translator: dashboardTranslator("en"),
      }),
    ).toBe(snapshot);

    // Every non-English Dashboard locale translates every label and keeps no English label behind.
    for (const language of DASHBOARD_LANGUAGES) {
      if (language === "en") {
        continue;
      }

      const locale: Record<string, string> = readDashboardLocale(language);
      const worded: string = plain(
        MonitorRootCauseWording.wordRootCause({
          rootCause: snapshot,
          translator: dashboardTranslator(language),
          setsValuesApart: true,
        }),
      );

      for (const key of [
        "SNMP Response Time",
        "ICMP Reachability",
        "ICMP Response Time",
        "Packet Loss",
        "Ping Error",
      ]) {
        expect(locale[key]).toBeDefined();
        expect(worded).toContain(`- ${locale[key]}: `);
      }

      expect(worded).toContain(locale["Unreachable"] as string);
    }

    // German formats units and numbers in German style.
    const german: string = plain(
      MonitorRootCauseWording.wordRootCause({
        rootCause: snapshot,
        translator: dashboardTranslator("de"),
      }),
    );
    expect(german).toContain("- SNMP-Antwortzeit: 2.429 ms");
    expect(german).toContain("- ICMP-Erreichbarkeit: Nicht erreichbar");
    expect(german).toContain("- ICMP-Antwortzeit: 54 ms");
    expect(german).toContain("- Paketverlust: 12,5 %");
  });
});
