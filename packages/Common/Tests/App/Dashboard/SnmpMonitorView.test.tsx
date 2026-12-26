import "@testing-library/jest-dom";
import { afterEach, beforeAll, describe, expect, test } from "@jest/globals";
import { cleanup, render, RenderResult } from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import * as React from "react";
import { I18nextProvider } from "react-i18next";
import { PROBE_MESSAGE_LINE_TEST_ID } from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/SummaryView/ProbeMessageLine";
import SnmpMonitorView from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/SummaryView/SnmpMonitorView";
import { SUMMARY_FACT_TEST_ID } from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/SummaryView/SummaryFacts";
import ObjectID from "../../../Types/ObjectID";
import { PingFallbackCause } from "../../../Types/Probe/PingFallback";
import ProbeMonitorResponse from "../../../Types/Probe/ProbeMonitorResponse";
import {
  ProbeFailureCause,
  writeProbeFailureCause,
} from "../../../Utils/Monitor/ProbeFailureCauses";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";
import { quietDashTextIn } from "../../Helpers/QuietDash";

/*
 * Issue #11880: A Network Device monitor's summary used to show only top-level
 * Status (ping OR SNMP), SNMP Response Time, top-level Error, and Interfaces.
 * When SNMP succeeded while ICMP ping failed, a user inspecting an Offline
 * ICMP monitor saw "Status: Online", healthy interfaces, and no error or ping
 * details at all. These pin the ICMP Ping summary facts and Ping Error
 * behavior across all poll combinations and languages.
 */

type Language = "en" | "de" | "ar" | "fa";

const LANGUAGES: Array<Language> = ["en", "de", "ar", "fa"];
const MONITORED_AT: Date = new Date(Date.UTC(2026, 11, 1, 12, 0));

const instances: Partial<Record<Language, i18n>> = {};

beforeAll(async () => {
  for (const language of LANGUAGES) {
    const instance: i18n = createInstance();
    await instance.init({
      lng: language,
      fallbackLng: "en",
      resources: {
        [language]: { translation: readDashboardLocale(language) },
      },
      interpolation: { escapeValue: false },
      keySeparator: false,
      nsSeparator: false,
    });
    instances[language] = instance;
  }
});

afterEach(() => {
  cleanup();
});

const renderIn: (
  language: Language,
  element: React.ReactElement,
) => RenderResult = (
  language: Language,
  element: React.ReactElement,
): RenderResult => {
  return render(
    <I18nextProvider i18n={instances[language]!}>{element}</I18nextProvider>,
  );
};

const textOf: (element: Element | null | undefined) => string = (
  element: Element | null | undefined,
): string => {
  return withoutIsolateMarks(element?.textContent || "").trim();
};

const wordOf: (language: Language, key: string) => string = (
  language: Language,
  key: string,
): string => {
  return readDashboardLocale(language)[key] || key;
};

const factTitles: (container: HTMLElement) => Array<string> = (
  container: HTMLElement,
): Array<string> => {
  return Array.from(
    container.querySelectorAll(`[data-testid="${SUMMARY_FACT_TEST_ID}"]`),
  ).map((card: Element): string => {
    return textOf(card.firstElementChild);
  });
};

const factCard: (
  container: HTMLElement,
  language: Language,
  title: string,
) => Element = (
  container: HTMLElement,
  language: Language,
  title: string,
): Element => {
  const worded: string = wordOf(language, title);
  const card: Element | undefined = Array.from(
    container.querySelectorAll(`[data-testid="${SUMMARY_FACT_TEST_ID}"]`),
  ).find((candidate: Element): boolean => {
    return textOf(candidate.firstElementChild) === worded;
  });

  if (!card) {
    throw new Error(`No "${title}" fact in ${language}`);
  }

  return card;
};

const factValue: (
  container: HTMLElement,
  language: Language,
  title: string,
) => string = (
  container: HTMLElement,
  language: Language,
  title: string,
): string => {
  return textOf(factCard(container, language, title).lastElementChild);
};

const buildResponse: (
  overrides: Partial<ProbeMonitorResponse>,
) => ProbeMonitorResponse = (
  overrides: Partial<ProbeMonitorResponse>,
): ProbeMonitorResponse => {
  return {
    projectId: new ObjectID("11111111-1111-4111-8111-111111111111"),
    monitorId: new ObjectID("22222222-2222-4222-8222-222222222222"),
    monitorStepId: new ObjectID("33333333-3333-4333-8333-333333333333"),
    probeId: new ObjectID("44444444-4444-4444-8444-444444444444"),
    isOnline: true,
    failureCause: "",
    monitoredAt: MONITORED_AT,
    ...overrides,
  } as ProbeMonitorResponse;
};

describe("SnmpMonitorView ICMP ping summary", () => {
  test("SNMP Up + ICMP Down shows Unreachable, 100% loss without 0/0 counts, and Ping Error without a top-level Error", () => {
    const pingCause: string = writeProbeFailureCause(
      ProbeFailureCause.PingNoEchoReply,
      { host: "10.249.62.11", count: 2 },
    );
    const { container, getByTestId } = renderIn(
      "en",
      <SnmpMonitorView
        probeName="Site Probe"
        probeMonitorResponse={buildResponse({
          isOnline: true,
          failureCause: "",
          snmpResponse: {
            isOnline: true,
            responseTimeInMs: 42,
            failureCause: "",
            oidResponses: [],
          },
          pingResponse: {
            packetsSent: 0,
            packetsReceived: 0,
            packetLossPercent: 100,
            isReachable: false,
            failureCause: pingCause,
          },
        })}
      />,
    );

    expect(getByTestId("snmp-monitor-ping-facts")).toBeInTheDocument();
    expect(factValue(container, "en", "Status")).toBe("Online");
    expect(factValue(container, "en", "ICMP Reachability")).toBe("Unreachable");
    expect(factValue(container, "en", "ICMP Response Time")).toBe(
      quietDashTextIn("Not set"),
    );
    expect(factValue(container, "en", "Packet Loss")).toBe("100%");
    expect(factValue(container, "en", "Packet Loss")).not.toContain("0/0");
    expect(factValue(container, "en", "Ping Error")).toBe(pingCause);
    expect(factTitles(container)).not.toContain("Error");
  });

  test.each(LANGUAGES)(
    "in %s: Ping Error translates probe-side ICMP privilege failures via ProbeMessageLine",
    (language: Language) => {
      const icmpUnusable: string = writeProbeFailureCause(
        ProbeFailureCause.PingIcmpNotUsable,
        { output: "ping: socket: Operation not permitted" },
      );

      const { container } = renderIn(
        language,
        <SnmpMonitorView
          probeMonitorResponse={buildResponse({
            isOnline: true,
            failureCause: "",
            snmpResponse: {
              isOnline: true,
              responseTimeInMs: 30,
              failureCause: "",
              oidResponses: [],
            },
            pingResponse: {
              packetsSent: 0,
              packetsReceived: 0,
              packetLossPercent: 100,
              isReachable: false,
              failureCause: icmpUnusable,
            },
          })}
        />,
      );

      const line: Element | null = factCard(
        container,
        language,
        "Ping Error",
      ).querySelector(`[data-testid="${PROBE_MESSAGE_LINE_TEST_ID}"]`);

      expect(line).not.toBeNull();
      expect(textOf(line)).toContain("ping: socket: Operation not permitted");

      if (language !== "en") {
        expect(textOf(line)).not.toContain(
          "ICMP ping is not usable on this probe:",
        );
      }
    },
  );

  test("a device that its probe could not ping is not Offline: its state is unknown, and why (#17751)", () => {
    const reason: string = "It has no CAP_NET_RAW.";

    for (const port of [80, undefined]) {
      const { container, unmount } = renderIn(
        "en",
        <SnmpMonitorView
          probeMonitorResponse={buildResponse({
            isOnline: undefined,
            pingFallback: {
              ...(port ? { port: port } : {}),
              cause: PingFallbackCause.NoIcmpOnProbe,
              reason: reason,
            },
          })}
        />,
      );

      expect(factValue(container, "en", "Status")).toBe("Unknown");
      expect(factTitles(container)).not.toContain("ICMP Reachability");

      const checkedWith: string = factValue(container, "en", "Checked With");
      expect(checkedWith).toContain(reason);
      // A probe from before 18.8.0 connected to nothing.
      expect(checkedWith.includes("A TCP connection to port 80")).toBe(
        port === 80,
      );
      unmount();
    }
  });

  test("ping-only device failure does not duplicate the same message in both Error and Ping Error", () => {
    const pingCause: string = writeProbeFailureCause(
      ProbeFailureCause.PingNoEchoReply,
      { host: "10.249.62.11", count: 2 },
    );

    const { container } = renderIn(
      "en",
      <SnmpMonitorView
        probeMonitorResponse={buildResponse({
          isOnline: false,
          failureCause: pingCause,
          pingResponse: {
            packetsSent: 0,
            packetsReceived: 0,
            packetLossPercent: 100,
            isReachable: false,
            failureCause: pingCause,
          },
        })}
      />,
    );

    expect(factValue(container, "en", "Error")).toBe(pingCause);
    expect(factValue(container, "en", "ICMP Reachability")).toBe("Unreachable");
    expect(factTitles(container)).not.toContain("Ping Error");
  });

  test("SNMP Down + ICMP Down with distinct errors shows both Error and Ping Error", () => {
    const snmpCause: string = "SNMP timed out after 3 attempts";
    const pingCause: string = writeProbeFailureCause(
      ProbeFailureCause.PingNoEchoReply,
      { host: "10.249.62.11", count: 2 },
    );

    const { container } = renderIn(
      "en",
      <SnmpMonitorView
        probeMonitorResponse={buildResponse({
          isOnline: false,
          failureCause: snmpCause,
          snmpResponse: {
            isOnline: false,
            responseTimeInMs: 0,
            failureCause: snmpCause,
            oidResponses: [],
          },
          pingResponse: {
            packetsSent: 0,
            packetsReceived: 0,
            packetLossPercent: 100,
            isReachable: false,
            failureCause: pingCause,
          },
        })}
      />,
    );

    expect(factValue(container, "en", "Error")).toBe(snmpCause);
    expect(factValue(container, "en", "Ping Error")).toBe(pingCause);
  });

  test("stale poll shows stale Error once alongside Unreachable and 100% loss", () => {
    const staleReason: string =
      "No poll of this device has arrived for 37 minutes (the last one ran at 2026-12-01T11:23:00.000Z). Its probe may be down or disconnected, or unable to poll all of its devices on time.";

    const { container } = renderIn(
      "en",
      <SnmpMonitorView
        probeMonitorResponse={buildResponse({
          isOnline: false,
          failureCause: staleReason,
          pingResponse: {
            packetsSent: 0,
            packetsReceived: 0,
            packetLossPercent: 100,
            isReachable: false,
          },
        })}
      />,
    );

    expect(factValue(container, "en", "Status")).toBe("Offline");
    expect(factValue(container, "en", "Error")).toBe(staleReason);
    expect(factValue(container, "en", "ICMP Reachability")).toBe("Unreachable");
    expect(factValue(container, "en", "Packet Loss")).toBe("100%");
    expect(factTitles(container)).not.toContain("Ping Error");
  });

  test("healthy ICMP ping with packet counts shows Reachable, RTT, and received/sent ratio", () => {
    const { container } = renderIn(
      "en",
      <SnmpMonitorView
        probeMonitorResponse={buildResponse({
          isOnline: true,
          snmpResponse: {
            isOnline: true,
            responseTimeInMs: 42,
            failureCause: "",
            oidResponses: [],
          },
          pingResponse: {
            packetsSent: 3,
            packetsReceived: 3,
            packetLossPercent: 0,
            avgRoundTripTimeInMs: 12.5,
            isReachable: true,
          },
        })}
      />,
    );

    expect(factValue(container, "en", "ICMP Reachability")).toBe("Reachable");
    expect(factValue(container, "en", "ICMP Response Time")).toBe(
      "12.5\u00A0ms",
    );
    expect(factValue(container, "en", "Packet Loss")).toBe("0% (3/3 received)");
    expect(factTitles(container)).not.toContain("Ping Error");
  });

  test("legacy SNMP response without pingResponse omits the ICMP ping block", () => {
    const { queryByTestId } = renderIn(
      "en",
      <SnmpMonitorView
        probeMonitorResponse={buildResponse({
          isOnline: true,
          snmpResponse: {
            isOnline: true,
            responseTimeInMs: 42,
            failureCause: "",
            oidResponses: [],
          },
        })}
      />,
    );

    expect(queryByTestId("snmp-monitor-ping-facts")).toBeNull();
  });
});
