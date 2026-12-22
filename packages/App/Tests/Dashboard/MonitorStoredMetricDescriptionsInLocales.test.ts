// UX rule: Docs/ux/README.md#in-every-language
import { describe, expect, test } from "@jest/globals";
import SloMetricType from "Common/Types/ServiceLevelObjective/SloMetricType";
import { SLO_CURRENT_BURN_RATE_WINDOW_MINUTES } from "Common/Utils/Slo/SloEvaluation";
import SloMetricTypeUtil from "Common/Utils/Slo/SloMetricType";
import {
  DASHBOARD_LANGUAGES,
  isWordedInDashboardLocale,
  readDashboardLocale,
} from "Common/Tests/Helpers/DashboardLocales";
import { SLO_BURN_RATE_CHART_DESCRIPTION } from "../../FeatureSet/Dashboard/src/Components/Slo/SloMetricsQueryConfig";
import {
  asWrittenTokensMissing,
  fullStopsOf,
  numbersMissing,
} from "./DescriptionWordsKept";

/*
 * WHAT A MONITOR'S STORED SERIES SAY THEY ARE, IN THE READER'S LANGUAGE
 * (#8356).
 *
 * When a monitor runs, the server stores each series it writes as a
 * MetricType with a description (Common/Server/Utils/Monitor/
 * MonitorMetricUtil), and the metrics list draws it under the series' name,
 * looked up once (MetricRow). The host, SNMP, HTTP phase, NTP and probe
 * series' descriptions were English literals no locale held, and eight
 * more were glued from a CheckOn value at run time ("Is Online" + " status
 * for monitor"), so they could never be keys. So was the SLO Burn Rate
 * series', which wrote its window into the sentence.
 *
 * Each is written out whole now and marked (translationKey), the file a
 * keys root of the Dashboard's extractor, and worded in every Dashboard
 * language, keeping the names, numbers and units the English gives. The
 * English words stay as they were, so a series a monitor stored before
 * reads in the reader's language too.
 */

// A description handed as a bare literal, or glued from a criteria's name.
const UNKEYED: RegExp =
  /description\s*(?::|=)\s*(?:"|'|CheckOn\.|[A-Za-z]+\s*\+)/g;

const NAMES: ReadonlyArray<string> = [
  "SNMP",
  "OID",
  "DNS",
  "TCP",
  "TLS",
  "CPU",
  "VM",
  "NTP",
  "Port",
  "ESTABLISHED",
  "LISTEN",
  "ms",
];

function unkeyedIn(source: string): Array<string> {
  return source.match(UNKEYED) || [];
}

const STORED: ReadonlyArray<string> = [
  "1-minute load average",
  "15-minute load average",
  "5-minute load average",
  "CPU Usage (in %) of Server/VM",
  "CPU time spent idle",
  "CPU time spent in kernel space",
  "CPU time spent in user space",
  "CPU time spent waiting on I/O",
  "CPU time stolen by the hypervisor",
  "Count of ESTABLISHED network connections",
  "Count of LISTENing network sockets",
  "DNS lookup time for this Port monitor",
  "DNS lookup time for this monitor",
  "Disk Usage (in %) of Server/VM",
  "Execution Time (in ms) of this monitor",
  "Host uptime in seconds",
  "How many of the probes this monitor watches are behind",
  "How many of the probes this monitor watches are connected",
  "How many of the probes this monitor watches are disconnected",
  "How many whole days the SSL certificate the probe was served has left before it expires. It drops by one a day, and jumps up when the certificate is renewed.",
  "ICMP Response Time (in ms) of the device's ping",
  "Is Online status for monitor",
  "Jitter (in ms) for this monitor",
  "Memory Usage (in %) of Server/VM",
  "Memory available to new allocations",
  "NTP Clock Offset (in ms) of this time server",
  "NTP Is Synchronized status of this time server",
  "NTP Root Dispersion (in ms) of this time server",
  "NTP Stratum of this time server",
  "Network bytes received since boot (per-interface)",
  "Network bytes sent since boot (per-interface)",
  "Network packets received since boot (per-interface)",
  "Network packets sent since boot (per-interface)",
  "Network receive errors since boot (per-interface)",
  "Network transmit errors since boot (per-interface)",
  "Packet Loss (in %) for this monitor",
  "Response Status Code for this monitor",
  "Response Time (in ms) of this monitor",
  "Response download time for this monitor",
  "SNMP interface errors per second",
  "SNMP interface inbound bandwidth",
  "SNMP interface operational status (1 up, 0 down)",
  "SNMP interface outbound bandwidth",
  "SNMP interface utilization",
  "Swap memory usage percentage",
  "TCP connect time for this Port monitor",
  "TCP connect time for this monitor",
  "TLS handshake time for this monitor",
  "Time to first byte for this monitor",
  "Total bytes read from disk since boot",
  "Total bytes written to disk since boot",
  "Total disk read operations since boot",
  "Total disk write operations since boot",
  "Total running processes on the server",
  "Value of a polled SNMP OID",
  "Whether the device answered its probe's ping (1 yes, 0 no)",
];

const BURN_RATE: string = SloMetricTypeUtil.getDescription(
  SloMetricType.BurnRate,
);

const TEXTS: Array<string> = [...STORED, BURN_RATE];

const english: Record<string, string> = readDashboardLocale("en");

describe("what the server stores as each monitor series' description", () => {
  test("includes every stored monitor series description expected by the Dashboard locales", () => {
    expect(STORED.length).toBeGreaterThan(45);

    for (const text of [
      "Total running processes on the server",
      "SNMP interface operational status (1 up, 0 down)",
      "Is Online status for monitor",
      "CPU Usage (in %) of Server/VM",
      "NTP Is Synchronized status of this time server",
      "Response Status Code for this monitor",
    ]) {
      expect({ text, stored: STORED.includes(text) }).toEqual({
        text,
        stored: true,
      });
    }
  });

  test("a bare or a glued description is caught (control)", () => {
    expect(
      unkeyedIn(
        [
          'metricType.description = CheckOn.IsOnline + " status for monitor";',
          'description: "Host uptime in seconds",',
          'description: translationKey("Host uptime in seconds"),',
          "description: definition.description,",
        ].join("\n"),
      ),
    ).toEqual(["description = CheckOn.", 'description: "']);
  });

  test("the SLO Burn Rate series says its window as the Burn Rate chart does", () => {
    expect(BURN_RATE).toBe(
      SLO_BURN_RATE_CHART_DESCRIPTION.other
        .split("{{count}}")
        .join(String(SLO_CURRENT_BURN_RATE_WINDOW_MINUTES)),
    );
  });

  test("is a key of the Dashboard's English locale", () => {
    expect(
      TEXTS.filter((text: string): boolean => {
        return english[text] === undefined;
      }),
    ).toEqual([]);
  });

  test.each(DASHBOARD_LANGUAGES)(
    "is worded in %s, keeping its names, numbers, units and full stop",
    (language: string) => {
      const words: Record<string, string> = readDashboardLocale(language);
      const stops: ReadonlyArray<string> = fullStopsOf(language);
      const broken: Array<{ text: string; lost: Array<string> }> = [];

      for (const text of TEXTS) {
        if (!isWordedInDashboardLocale(text, language)) {
          broken.push({ text, lost: ["its wording"] });
          continue;
        }

        const worded: string = words[text] as string;
        const lost: Array<string> = [
          ...asWrittenTokensMissing(text, worded, NAMES),
          ...numbersMissing(text, worded),
        ];

        if (text.includes("%") && !worded.includes("%")) {
          lost.push("%");
        }

        if (
          text.endsWith(".") &&
          !stops.some((stop: string): boolean => {
            return worded.trimEnd().endsWith(stop);
          })
        ) {
          lost.push("its full stop");
        }

        if (lost.length > 0) {
          broken.push({ text, lost });
        }
      }

      expect({ language, broken }).toEqual({ language, broken: [] });
    },
  );
});
