import { describe, expect, test } from "@jest/globals";
import AggregateModel from "Common/Types/BaseDatabase/AggregatedModel";
import NetworkPathTrace, {
  TraceRouteHop,
} from "Common/Types/Monitor/NetworkMonitor/NetworkPathTrace";
import { NetworkTopologyNode } from "Common/Types/Monitor/SnmpMonitor/NetworkTopology";
import { NetworkDeviceDiagnosticPingResult } from "Common/Types/NetworkDevice/NetworkDeviceDiagnosticResult";
import NetworkDeviceDiagnosticType from "Common/Types/NetworkDevice/NetworkDeviceDiagnosticType";
/*
 * Static import on purpose. The module is pure (Common/Types only), so it
 * loads in the App suite's plain Node environment without a browser stub —
 * and DeviceDiagnosticsWiring.test.ts pins that it stays that way.
 */
import * as DeviceDiagnosticsViewModel from "../../FeatureSet/Dashboard/src/Components/NetworkDevice/DeviceDiagnosticsViewModel";
import {
  DIAGNOSTIC_MAX_CONSECUTIVE_POLL_FAILURES,
  DIAGNOSTIC_MAX_POLL_ATTEMPTS,
  DIAGNOSTIC_POLL_INTERVAL_IN_MS,
  DIAGNOSTIC_TIMEOUT_IN_MS,
  LATEST_CHECK_TYPES,
  LATEST_CHECK_WINDOW_IN_MINUTES,
  LatencySummary,
  PingResultSummary,
  TraceRouteSummary,
  canRunDiagnosticsOnNode,
  describeLatestCheckFacts,
  describePingResult,
  describeTraceRoute,
  describeWhereDiagnosticsRun,
  diagnosticTimeoutMessage,
  formatPercent,
  formatRoundTrip,
  getResumedPollAttempt,
  latencyPointsFromAggregates,
  summarizeLatencySeries,
} from "../../FeatureSet/Dashboard/src/Components/NetworkDevice/DeviceDiagnosticsViewModel";

/*
 * Issue #3745: the words the drawer uses for a ping or traceroute result.
 * Pinned here rather than through a renderer because these are the
 * sentences an operator reads to decide whether to page somebody, and a
 * regression in "Reachable with packet loss" → "Reachable" is invisible to
 * a type checker.
 */

const MANAGED_SWITCH: NetworkTopologyNode = {
  id: "switch-1",
  name: "core-sw-01",
  isManaged: true,
  kind: "device",
  status: "up",
};

function pingResult(
  overrides: Partial<NetworkDeviceDiagnosticPingResult> = {},
): NetworkDeviceDiagnosticPingResult {
  return {
    isOnline: true,
    failureCause: "",
    pingResponse: {
      packetsSent: 5,
      packetsReceived: 5,
      packetLossPercent: 0,
      minRoundTripTimeInMs: 10.24,
      maxRoundTripTimeInMs: 20.06,
      avgRoundTripTimeInMs: 12.44,
      jitterInMs: 1.234,
    },
    ...overrides,
  };
}

function rowValue(summary: PingResultSummary, label: string): string {
  const found: { label: string; value: string } | undefined = summary.rows.find(
    (row: { label: string; value: string }): boolean => {
      return row.label === label;
    },
  );

  if (!found) {
    throw new Error(`No row labelled ${label}`);
  }

  return found.value;
}

describe("polling constants", () => {
  test("polls every three seconds and gives up after two minutes", () => {
    expect(DIAGNOSTIC_POLL_INTERVAL_IN_MS).toBe(3000);
    expect(DIAGNOSTIC_TIMEOUT_IN_MS).toBe(120000);
    expect(DIAGNOSTIC_MAX_POLL_ATTEMPTS).toBe(40);
  });

  test("the attempt cap is derived from the two, not typed separately", () => {
    expect(DIAGNOSTIC_MAX_POLL_ATTEMPTS).toBe(
      Math.ceil(DIAGNOSTIC_TIMEOUT_IN_MS / DIAGNOSTIC_POLL_INTERVAL_IN_MS),
    );
  });

  /*
   * A single rejected read is retried; only a streak ends the run. Three is
   * nine seconds of a dead API, well short of the two-minute cap.
   */
  test("tolerates two rejected reads in a row, not three", () => {
    expect(DIAGNOSTIC_MAX_CONSECUTIVE_POLL_FAILURES).toBe(3);
    expect(DIAGNOSTIC_MAX_CONSECUTIVE_POLL_FAILURES).toBeLessThan(
      DIAGNOSTIC_MAX_POLL_ATTEMPTS,
    );
  });
});

describe("canRunDiagnosticsOnNode", () => {
  test("a managed device node qualifies", () => {
    expect(canRunDiagnosticsOnNode(MANAGED_SWITCH)).toBe(true);
  });

  test("an older payload with no kind still qualifies when managed", () => {
    expect(
      canRunDiagnosticsOnNode({ ...MANAGED_SWITCH, kind: undefined }),
    ).toBe(true);
  });

  test("an unmanaged neighbour has no row and no probe to run from", () => {
    expect(
      canRunDiagnosticsOnNode({
        ...MANAGED_SWITCH,
        id: "unmanaged:phone",
        isManaged: false,
        kind: "unmanaged",
      }),
    ).toBe(false);
  });

  test("an endpoint is not something the map pings, managed or not", () => {
    expect(
      canRunDiagnosticsOnNode({ ...MANAGED_SWITCH, kind: "endpoint" }),
    ).toBe(false);
    expect(
      canRunDiagnosticsOnNode({
        ...MANAGED_SWITCH,
        isManaged: false,
        kind: "endpoint",
      }),
    ).toBe(false);
  });
});

describe("describePingResult", () => {
  test("a clean ping is Reachable with the four statistics rows", () => {
    const summary: PingResultSummary = describePingResult(pingResult());

    expect(summary.headline).toBe("Reachable");
    expect(summary.tone).toBe("up");
    expect(
      summary.rows.map((row: { label: string; value: string }): string => {
        return row.label;
      }),
    ).toEqual(["Average RTT", "Min / Max RTT", "Jitter", "Packet loss"]);
    expect(rowValue(summary, "Average RTT")).toBe("12.4\u00A0ms");
    expect(rowValue(summary, "Min / Max RTT")).toBe(
      "10.2\u00A0ms / 20.1\u00A0ms",
    );
    expect(rowValue(summary, "Jitter")).toBe("1.2\u00A0ms");
    expect(rowValue(summary, "Packet loss")).toBe("0% (5/5 received)");
  });

  test("names the host first when the caller knows it", () => {
    const summary: PingResultSummary = describePingResult(
      pingResult(),
      "10.0.0.1",
    );

    expect(summary.rows[0]).toEqual({ label: "Host", value: "10.0.0.1" });
  });

  test("some replies lost is degraded, not up and not down", () => {
    const summary: PingResultSummary = describePingResult(
      pingResult({
        pingResponse: {
          packetsSent: 5,
          packetsReceived: 3,
          packetLossPercent: 40,
          avgRoundTripTimeInMs: 30,
        },
      }),
    );

    expect(summary.headline).toBe("Reachable with packet loss");
    expect(summary.tone).toBe("degraded");
    expect(rowValue(summary, "Packet loss")).toBe("40% (3/5 received)");
  });

  test("every reply lost is Unreachable, with the cause and 100% loss", () => {
    const summary: PingResultSummary = describePingResult(
      pingResult({
        isOnline: false,
        failureCause: "No reply from 10.0.0.9 after 5 packets.",
        pingResponse: {
          packetsSent: 5,
          packetsReceived: 0,
          packetLossPercent: 100,
        },
      }),
    );

    expect(summary.headline).toBe("Unreachable");
    expect(summary.tone).toBe("down");
    // The probe's message, which the drawer words (ProbeMessageLine, #8675).
    expect(summary.rows[0]).toEqual({
      label: "Reason",
      value: "No reply from 10.0.0.9 after 5 packets.",
      isProbeMessage: true,
    });
    expect(rowValue(summary, "Average RTT")).toBe("—");
    expect(rowValue(summary, "Packet loss")).toBe("100% (0/5 received)");
  });

  /*
   * isOnline is what the probe concluded; a payload that says offline with
   * a loss figure below 100 (a TCP fallback, an older probe) is still down.
   */
  test("trusts isOnline over the loss figure", () => {
    const summary: PingResultSummary = describePingResult(
      pingResult({ isOnline: false, failureCause: "" }),
    );

    expect(summary.headline).toBe("Unreachable");
    expect(summary.tone).toBe("down");
  });

  test("no packet statistics at all: only the cause is worth a row", () => {
    const summary: PingResultSummary = describePingResult({
      isOnline: false,
      failureCause: "ICMP is not usable on this probe.",
      pingResponse: undefined,
    });

    expect(summary.headline).toBe("Unreachable");
    expect(summary.tone).toBe("down");
    expect(summary.rows).toEqual([
      {
        label: "Reason",
        value: "ICMP is not usable on this probe.",
        isProbeMessage: true,
      },
    ]);
  });

  test("a fractional loss keeps one decimal", () => {
    expect(formatPercent(33.333)).toBe("33.3%");
    expect(formatPercent(0)).toBe("0%");
    expect(formatPercent(100)).toBe("100%");
  });
});

describe("describeTraceRoute", () => {
  const trace: NetworkPathTrace = {
    timestamp: new Date("2026-09-15T10:00:00Z"),
    traceRoute: {
      destinationAddress: "10.0.0.1",
      destinationHostName: "core.example.com",
      isComplete: true,
      totalHops: 3,
      failedHop: undefined,
      failureMessage: undefined,
      hops: [
        {
          hopNumber: 1,
          address: "192.168.1.1",
          hostName: "gw",
          roundTripTimeInMS: 1,
          isTimeout: false,
        },
        {
          hopNumber: 2,
          address: undefined,
          hostName: undefined,
          roundTripTimeInMS: undefined,
          isTimeout: true,
        },
        {
          hopNumber: 3,
          address: "10.0.0.1",
          hostName: "core.example.com",
          roundTripTimeInMS: 4,
          isTimeout: false,
        },
      ],
    },
  };

  test("a complete route counts its hops", () => {
    const summary: TraceRouteSummary = describeTraceRoute(trace);

    expect(summary.headline).toBe("Reached the destination in 3 hops");
    expect(summary.note).toBeUndefined();
    expect(summary.dnsLine).toBeUndefined();
    expect(summary.hops).toHaveLength(3);
  });

  test("one hop is singular", () => {
    const summary: TraceRouteSummary = describeTraceRoute({
      ...trace,
      traceRoute: {
        ...trace.traceRoute!,
        hops: [trace.traceRoute!.hops[0]!],
        totalHops: 1,
      },
    });

    expect(summary.headline).toBe("Reached the destination in 1 hop");
  });

  test("a broken route names the hop and carries the trace's own message", () => {
    const summary: TraceRouteSummary = describeTraceRoute({
      ...trace,
      traceRoute: {
        ...trace.traceRoute!,
        isComplete: false,
        failedHop: 4,
        failureMessage: "Destination host unreachable",
      },
    });

    expect(summary.headline).toBe("Route broke at hop 4");
    expect(summary.note).toBe("Destination host unreachable");
  });

  test("an incomplete route with no failed hop did not reach the destination", () => {
    const summary: TraceRouteSummary = describeTraceRoute({
      ...trace,
      traceRoute: { ...trace.traceRoute!, isComplete: false },
    });

    expect(summary.headline).toBe("Did not reach the destination");
    expect(summary.note).toBeUndefined();
  });

  test("no trace at all is still a sentence, with no hops", () => {
    const summary: TraceRouteSummary = describeTraceRoute({
      timestamp: trace.timestamp,
    });

    // Nothing was traced, so nothing is claimed about the route.
    expect(summary.headline).toBe("No path was recorded");
    expect(summary.note).toBeUndefined();
    expect(summary.hops).toEqual([]);
  });

  /*
   * A probe with no usable IPv6 cannot even open traceroute's socket: it
   * records zero hops and the reason. The drawer used to headline that as
   * "Did not reach the destination", which reads as the device's network
   * failing when not one probe packet was sent.
   */
  test("traceroute that never ran records no path and says why in the note", () => {
    const summary: TraceRouteSummary = describeTraceRoute({
      timestamp: trace.timestamp,
      traceRoute: {
        destinationAddress: "2001:518:2800:9::2",
        destinationHostName: undefined,
        isComplete: false,
        totalHops: 0,
        failedHop: undefined,
        failureMessage:
          "Traceroute could not run: this probe cannot send IPv6 traffic (connect: Cannot assign requested address).",
        hops: [],
      },
    });

    expect(summary.headline).toBe("No path was recorded");
    expect(summary.headline).not.toMatch(/reach/i);
    expect(summary.note).toBe(
      "Traceroute could not run: this probe cannot send IPv6 traffic (connect: Cannot assign requested address).",
    );
    expect(summary.hops).toEqual([]);
  });

  test("an older probe's raw execFile message still gets no route verdict", () => {
    const failureMessage: string =
      "Command failed: traceroute -6 -m 20 -w 3 2001:518:2800:9::2\n\nconnect: Cannot assign requested address\n";

    const summary: TraceRouteSummary = describeTraceRoute({
      timestamp: trace.timestamp,
      traceRoute: {
        ...trace.traceRoute!,
        destinationAddress: "2001:518:2800:9::2",
        isComplete: false,
        totalHops: 0,
        failureMessage,
        hops: [],
      },
    });

    expect(summary.headline).toBe("No path was recorded");
    expect(summary.note).toBe(failureMessage);
  });

  test("a traceroute that hit its deadline before any hop printed records no path", () => {
    const summary: TraceRouteSummary = describeTraceRoute({
      timestamp: trace.timestamp,
      traceRoute: {
        ...trace.traceRoute!,
        isComplete: false,
        totalHops: 0,
        failureMessage: "Traceroute timed out",
        hops: [],
      },
    });

    expect(summary.headline).toBe("No path was recorded");
    expect(summary.note).toBe("Traceroute timed out");
  });

  test("no hops wins over a completion or failed hop the payload claims", () => {
    const completeWithoutHops: TraceRouteSummary = describeTraceRoute({
      timestamp: trace.timestamp,
      traceRoute: { ...trace.traceRoute!, isComplete: true, hops: [] },
    });
    const brokenWithoutHops: TraceRouteSummary = describeTraceRoute({
      timestamp: trace.timestamp,
      traceRoute: {
        ...trace.traceRoute!,
        isComplete: false,
        failedHop: 2,
        hops: [],
      },
    });

    /*
     * Otherwise: "Reached the destination in 0 hops", and a hop number
     * with no table to find it in.
     */
    expect(completeWithoutHops.headline).toBe("No path was recorded");
    expect(brokenWithoutHops.headline).toBe("No path was recorded");
  });

  test("a stored trace with no hops array records no path instead of throwing", () => {
    const summary: TraceRouteSummary = describeTraceRoute({
      timestamp: trace.timestamp,
      traceRoute: {
        ...trace.traceRoute!,
        isComplete: false,
        hops: undefined as unknown as Array<TraceRouteHop>,
      },
    });

    expect(summary.headline).toBe("No path was recorded");
    expect(summary.hops).toEqual([]);
  });

  test("a DNS lookup that worked says what it resolved to", () => {
    const summary: TraceRouteSummary = describeTraceRoute({
      ...trace,
      dnsLookup: {
        hostName: "core.example.com",
        resolvedAddresses: ["10.0.0.1", "10.0.0.2"],
        resolvedInMS: 12,
        isSuccess: true,
        errorMessage: undefined,
      },
    });

    expect(summary.dnsLine).toBe(
      "core.example.com resolved to 10.0.0.1, 10.0.0.2 in 12\u00A0ms",
    );
  });

  test("a DNS lookup that failed says so, with the resolver's reason", () => {
    const summary: TraceRouteSummary = describeTraceRoute({
      ...trace,
      dnsLookup: {
        hostName: "core.example.com",
        resolvedAddresses: [],
        resolvedInMS: 3,
        isSuccess: false,
        errorMessage: "ENOTFOUND",
      },
    });

    expect(summary.dnsLine).toBe(
      "Lookup for core.example.com failed — ENOTFOUND",
    );
  });
});

describe("diagnosticTimeoutMessage", () => {
  test("names the probe when it is known", () => {
    const message: string = diagnosticTimeoutMessage(
      NetworkDeviceDiagnosticType.Ping,
      "Rack 3",
    );

    expect(message).toContain(
      'The probe "Rack 3" did not report a ping result',
    );
    expect(message).toContain("within two minutes");
    expect(message).toContain("probe is online");
    expect(message).toContain("supports on-demand diagnostics");
  });

  test("falls back to the device's probe, and names the traceroute", () => {
    const message: string = diagnosticTimeoutMessage(
      NetworkDeviceDiagnosticType.Traceroute,
    );

    expect(message).toContain(
      "This device's probe did not report a traceroute result",
    );
    expect(message).not.toContain('"');
  });
});

/*
 * Issue #12546: the device Overview's latest check - the newest ping or
 * traceroute of the past hour, a run still waiting picked up where its two
 * minutes stand, and the words around it.
 */
describe("the latest check's window", () => {
  test("is the hour the round-trip chart beside it covers", () => {
    expect(LATEST_CHECK_WINDOW_IN_MINUTES).toBe(60);
  });

  test("holds pings and traceroutes, never an SNMP walk", () => {
    expect([...LATEST_CHECK_TYPES]).toEqual([
      NetworkDeviceDiagnosticType.Ping,
      NetworkDeviceDiagnosticType.Traceroute,
    ]);
    expect(LATEST_CHECK_TYPES).not.toContain(
      NetworkDeviceDiagnosticType.SnmpWalk,
    );
  });
});

describe("getResumedPollAttempt", () => {
  test("a run asked for just now starts where a pressed one does", () => {
    expect(getResumedPollAttempt(0)).toBe(1);
    expect(getResumedPollAttempt(DIAGNOSTIC_POLL_INTERVAL_IN_MS - 1)).toBe(1);
  });

  test("each poll interval already waited is a read already spent", () => {
    expect(getResumedPollAttempt(DIAGNOSTIC_POLL_INTERVAL_IN_MS)).toBe(2);
    expect(getResumedPollAttempt(30000)).toBe(11);
    expect(getResumedPollAttempt(90000)).toBe(31);
  });

  /*
   * The total wait is the same two minutes from the press, whenever the
   * page was opened: the reads already spent plus the reads left make
   * the cap.
   */
  test("gives up two minutes after the run was asked for, wherever it is picked up", () => {
    for (
      let ageInMs: number = 0;
      ageInMs < DIAGNOSTIC_TIMEOUT_IN_MS;
      ageInMs += 1000
    ) {
      const attempt: number = getResumedPollAttempt(ageInMs)!;
      const readsLeft: number = DIAGNOSTIC_MAX_POLL_ATTEMPTS - attempt + 1;
      const givesUpAt: number =
        ageInMs + readsLeft * DIAGNOSTIC_POLL_INTERVAL_IN_MS;

      expect({ ageInMs, attempt: attempt >= 1 }).toEqual({
        ageInMs,
        attempt: true,
      });
      expect({
        ageInMs,
        attempt: attempt <= DIAGNOSTIC_MAX_POLL_ATTEMPTS,
      }).toEqual({ ageInMs, attempt: true });
      // Never early, and at most one interval late.
      expect({ ageInMs, early: givesUpAt < DIAGNOSTIC_TIMEOUT_IN_MS }).toEqual({
        ageInMs,
        early: false,
      });
      expect({
        ageInMs,
        late:
          givesUpAt > DIAGNOSTIC_TIMEOUT_IN_MS + DIAGNOSTIC_POLL_INTERVAL_IN_MS,
      }).toEqual({ ageInMs, late: false });
    }
  });

  test("a run past its two minutes is timed out, with no read left", () => {
    expect(getResumedPollAttempt(DIAGNOSTIC_TIMEOUT_IN_MS)).toBeNull();
    expect(getResumedPollAttempt(10 * 60 * 1000)).toBeNull();
    expect(getResumedPollAttempt(Number.POSITIVE_INFINITY)).toBeNull();
  });

  test("a run asked for ahead of the browser's clock has just started", () => {
    expect(getResumedPollAttempt(-5000)).toBe(1);
    expect(getResumedPollAttempt(Number.NaN)).toBe(1);
  });
});

describe("describeWhereDiagnosticsRun", () => {
  test("names the probe and the address when both are known", () => {
    expect(
      describeWhereDiagnosticsRun({
        probeName: "Rack 3",
        hostname: "10.0.0.1",
      }),
    ).toBe('Ping and Traceroute run from the probe "Rack 3" to 10.0.0.1.');
  });

  test("a probe the read could not name is this device's probe", () => {
    expect(describeWhereDiagnosticsRun({ hostname: "core-sw-01.lan" })).toBe(
      "Ping and Traceroute run from this device's probe to core-sw-01.lan.",
    );
  });

  test("with no address, says only where they run from", () => {
    expect(describeWhereDiagnosticsRun({ probeName: "Rack 3" })).toBe(
      "Ping and Traceroute run from this device's probe.",
    );
    expect(describeWhereDiagnosticsRun({})).toBe(
      "Ping and Traceroute run from this device's probe.",
    );
  });
});

describe("describeLatestCheckFacts", () => {
  const NOW: Date = new Date("2026-12-03T12:00:00.000Z");

  function plain(facts: Array<string>): Array<string> {
    // The number and its unit are held together (#8669): a no-break space.
    return facts.map((fact: string): string => {
      return fact.replace(/\u00a0/g, " ");
    });
  }

  test("which check, how long ago, and who ran it", () => {
    expect(
      plain(
        describeLatestCheckFacts({
          type: NetworkDeviceDiagnosticType.Ping,
          at: new Date("2026-12-03T11:57:00.000Z"),
          byName: "Jane Doe",
          now: NOW,
        }),
      ),
    ).toEqual(["Ping", "3 minutes ago", "Run by Jane Doe"]);
  });

  test("a traceroute is named as one", () => {
    expect(
      plain(
        describeLatestCheckFacts({
          type: NetworkDeviceDiagnosticType.Traceroute,
          at: new Date("2026-12-03T11:20:00.000Z"),
          now: NOW,
        }),
      ),
    ).toEqual(["Traceroute", "40 minutes ago"]);
  });

  test("the reader's own run, just pressed, names nobody", () => {
    expect(
      describeLatestCheckFacts({
        type: NetworkDeviceDiagnosticType.Ping,
        at: NOW,
        now: NOW,
      }),
    ).toEqual(["Ping", "a few seconds ago"]);
  });

  test("with no time known, says only which check and who", () => {
    expect(
      describeLatestCheckFacts({
        type: NetworkDeviceDiagnosticType.Ping,
        byName: "Jane Doe",
      }),
    ).toEqual(["Ping", "Run by Jane Doe"]);
  });
});

describe("summarizeLatencySeries", () => {
  test("nothing to summarize is undefined, not a row of zeros", () => {
    expect(summarizeLatencySeries([])).toBeUndefined();
  });

  test("one point is its own latest, min, max and average", () => {
    const summary: LatencySummary | undefined = summarizeLatencySeries([
      { time: "2026-09-15T10:00:00.000Z", value: 12.5 },
    ]);

    expect(summary).toEqual({
      latest: 12.5,
      min: 12.5,
      max: 12.5,
      avg: 12.5,
      count: 1,
    });
  });

  test("many points: the last is latest, the rest are folded", () => {
    const summary: LatencySummary | undefined = summarizeLatencySeries([
      { time: "2026-09-15T10:00:00.000Z", value: 10 },
      { time: "2026-09-15T10:01:00.000Z", value: 30 },
      { time: "2026-09-15T10:02:00.000Z", value: 20 },
    ]);

    expect(summary).toEqual({
      latest: 20,
      min: 10,
      max: 30,
      avg: 20,
      count: 3,
    });
  });
});

describe("latencyPointsFromAggregates", () => {
  test("sorts oldest first and drops rows with no number in them", () => {
    const rows: Array<AggregateModel> = [
      { timestamp: new Date("2026-09-15T10:02:00Z"), value: 20 },
      { timestamp: new Date("2026-09-15T10:00:00Z"), value: 10 },
      {
        timestamp: new Date("2026-09-15T10:01:00Z"),
        value: Number.NaN,
      },
      { timestamp: new Date("2026-09-15T10:03:00Z"), value: 30 },
    ];

    expect(latencyPointsFromAggregates(rows)).toEqual([
      { time: "2026-09-15T10:00:00.000Z", value: 10 },
      { time: "2026-09-15T10:02:00.000Z", value: 20 },
      { time: "2026-09-15T10:03:00.000Z", value: 30 },
    ]);
  });

  test("accepts the ISO strings the API actually returns", () => {
    const rows: Array<AggregateModel> = [
      {
        timestamp: "2026-09-15T10:00:00.000Z" as unknown as Date,
        value: 7,
      },
    ];

    expect(latencyPointsFromAggregates(rows)).toEqual([
      { time: "2026-09-15T10:00:00.000Z", value: 7 },
    ]);
  });
});

describe("formatRoundTrip", () => {
  test("one decimal, with the unit", () => {
    expect(formatRoundTrip(12.44)).toBe("12.4\u00A0ms");
    expect(formatRoundTrip(0)).toBe("0.0\u00A0ms");
    // A thousand or more takes its separator, as every duration does (#7418).
    expect(formatRoundTrip(1234.56)).toBe("1,234.6\u00A0ms");
  });

  test("a missing value is a dash, not NaN ms", () => {
    expect(formatRoundTrip(undefined)).toBe("—");
    expect(formatRoundTrip(Number.NaN)).toBe("—");
  });

  /*
   * Its own copy of the duration helper wrote "۱۲٫۴ ms" in Persian: it is
   * retired for the Dashboard's one helper (#7418).
   */
  test("the module keeps no duration helper of its own", () => {
    expect(
      (DeviceDiagnosticsViewModel as Record<string, unknown>)[
        "formatMilliseconds"
      ],
    ).toBeUndefined();
  });
});
