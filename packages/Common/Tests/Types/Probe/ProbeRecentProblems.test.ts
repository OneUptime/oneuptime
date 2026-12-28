import ProbeRecentProblemsUtil, {
  MAX_PROBE_DISCONNECTIONS,
  MAX_PROBE_RECENT_LOG_LINES,
  MAX_PROBE_RECENT_LOG_LINE_LENGTH,
  MAX_PROBE_STARTUP_SETTINGS_LENGTH,
  ProbeDisconnection,
  ProbeRecentLogLevel,
  ProbeRecentLogLine,
  ProbeRecentProblemsReport,
  ProbeReplicaRecentProblems,
  ProbeSelfTest,
  ProbeSelfTestOutcome,
  ProbeSelfTestStageName,
  ProbeStallPhase,
} from "../../../Types/Probe/ProbeRecentProblems";
import { JSONObject } from "../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT A PROBE SENDS OF WHAT WENT WRONG ON IT, READ AND KEPT (#12964).
 *
 * A probe's report is read strictly, whatever sent it: lines, disconnections
 * and the startup settings each cut to their bounds, anything not of their
 * shape left out. OneUptime keeps, per replica, what it sent in 24 hours:
 * the latest lines and disconnections within the bounds, one copy of a line
 * or a disconnection sent again, and the startup settings it last sent.
 */

const LINE: JSONObject = {
  time: "2026-12-04T10:02:05.000Z",
  level: "ERROR",
  message:
    "Request to the OneUptime server FAILED: POST https://oneuptime.example.com/probe-ingest/alive after 45012ms",
};

const DISCONNECTION: JSONObject = {
  from: "2026-12-04T10:02:00.000Z",
  to: "2026-12-04T10:12:00.000Z",
  failedRequestCount: 14,
  stalledAt: "TcpConnect",
  error: "timeout of 45000ms exceeded",
  selfTest: {
    testedAt: "2026-12-04T10:04:00.000Z",
    throughProxy: false,
    stages: [
      {
        stage: "tcp",
        outcome: "failed",
        elapsedInMs: 10003,
        error: "No TCP handshake within 10000ms",
      },
      { stage: "dns", outcome: "passed", elapsedInMs: 3, error: null },
      { stage: "tls", outcome: "skipped", elapsedInMs: null, error: null },
      {
        stage: "http",
        outcome: "failed",
        elapsedInMs: 10001,
        error: "timeout of 10000ms exceeded",
      },
    ],
  },
};

function report(overrides: JSONObject = {}): JSONObject {
  return {
    instanceId: "office-probe-7d9f",
    hostname: "office-probe-7d9f",
    startupSettings:
      '{\n  "probeIngestUrl": "https://oneuptime.example.com/probe-ingest"\n}',
    lines: [LINE],
    disconnections: [DISCONNECTION],
    ...overrides,
  };
}

function read(value: unknown): ProbeRecentProblemsReport {
  const parsed: ProbeRecentProblemsReport | null =
    ProbeRecentProblemsUtil.readReport(value);

  expect(parsed).not.toBeNull();

  return parsed as ProbeRecentProblemsReport;
}

describe("a probe's report, read", () => {
  test("a disconnection keeps when, how many failed, where they stalled, the error and the self-test's stages in order", () => {
    const parsed: ProbeRecentProblemsReport = read(report());

    expect(parsed.disconnections).toEqual([
      {
        from: "2026-12-04T10:02:00.000Z",
        to: "2026-12-04T10:12:00.000Z",
        failedRequestCount: 14,
        stalledAt: ProbeStallPhase.TcpConnect,
        error: "timeout of 45000ms exceeded",
        selfTest: {
          testedAt: "2026-12-04T10:04:00.000Z",
          throughProxy: false,
          stages: [
            {
              stage: ProbeSelfTestStageName.Dns,
              outcome: ProbeSelfTestOutcome.Passed,
              elapsedInMs: 3,
              error: null,
            },
            {
              stage: ProbeSelfTestStageName.Tcp,
              outcome: ProbeSelfTestOutcome.Failed,
              elapsedInMs: 10003,
              error: "No TCP handshake within 10000ms",
            },
            {
              stage: ProbeSelfTestStageName.Tls,
              outcome: ProbeSelfTestOutcome.Skipped,
              elapsedInMs: null,
              error: null,
            },
            {
              stage: ProbeSelfTestStageName.Http,
              outcome: ProbeSelfTestOutcome.Failed,
              elapsedInMs: 10001,
              error: "timeout of 10000ms exceeded",
            },
          ],
        },
      },
    ]);
    expect(parsed.lines).toEqual([
      { ...LINE, level: ProbeRecentLogLevel.Error },
    ]);
  });

  test("no replica id is no report", () => {
    expect(
      ProbeRecentProblemsUtil.readReport(report({ instanceId: "  " })),
    ).toBeNull();
    expect(ProbeRecentProblemsUtil.readReport("lines")).toBeNull();
    expect(ProbeRecentProblemsUtil.readReport([report()])).toBeNull();
  });

  test("what is not of its shape is left out: a line of another level or no time, a disconnection that ends before it starts", () => {
    const parsed: ProbeRecentProblemsReport = read(
      report({
        lines: [
          LINE,
          { ...LINE, level: "INFO" },
          { ...LINE, time: "yesterday" },
          { ...LINE, message: "   " },
          "a line",
        ],
        disconnections: [
          DISCONNECTION,
          { ...DISCONNECTION, to: "2026-12-04T09:00:00.000Z" },
          { ...DISCONNECTION, failedRequestCount: -1 },
          {
            ...DISCONNECTION,
            stalledAt: "Somewhere",
            from: "2026-12-04T11:00:00.000Z",
            to: "2026-12-04T11:05:00.000Z",
          },
        ],
      }),
    );

    expect(parsed.lines).toHaveLength(1);
    expect(parsed.disconnections).toHaveLength(2);
    // A phase the probe does not name is Unknown.
    expect(parsed.disconnections[1]!.stalledAt).toBe(ProbeStallPhase.Unknown);
  });

  test("each is cut to its bounds: the latest lines and disconnections, a line's length, the settings' length", () => {
    const lines: Array<JSONObject> = [];

    for (let i: number = 0; i < MAX_PROBE_RECENT_LOG_LINES + 10; i++) {
      lines.push({
        ...LINE,
        time: new Date(Date.UTC(2026, 11, 4, 10, 0, i)).toISOString(),
        message: `line ${i} ${"x".repeat(2 * MAX_PROBE_RECENT_LOG_LINE_LENGTH)}`,
      });
    }

    const disconnections: Array<JSONObject> = [];

    for (let i: number = 0; i < MAX_PROBE_DISCONNECTIONS + 5; i++) {
      disconnections.push({
        ...DISCONNECTION,
        from: new Date(Date.UTC(2026, 11, 4, 0, i)).toISOString(),
        to: new Date(Date.UTC(2026, 11, 4, 0, i, 30)).toISOString(),
      });
    }

    const parsed: ProbeRecentProblemsReport = read(
      report({
        lines,
        disconnections,
        startupSettings: "y".repeat(2 * MAX_PROBE_STARTUP_SETTINGS_LENGTH),
      }),
    );

    expect(parsed.lines).toHaveLength(MAX_PROBE_RECENT_LOG_LINES);
    expect(parsed.lines[0]!.message.startsWith("line 10 ")).toBe(true);
    expect(parsed.lines[0]!.message).toHaveLength(
      MAX_PROBE_RECENT_LOG_LINE_LENGTH,
    );
    expect(parsed.lines[0]!.message.endsWith("…")).toBe(true);
    expect(parsed.disconnections).toHaveLength(MAX_PROBE_DISCONNECTIONS);
    expect(parsed.disconnections[0]!.from).toBe("2026-12-04T00:05:00.000Z");
    expect(parsed.startupSettings).toHaveLength(
      MAX_PROBE_STARTUP_SETTINGS_LENGTH,
    );
  });

  test("a line keeps its line breaks, and loses other control characters", () => {
    const parsed: ProbeRecentProblemsReport = read(
      report({
        lines: [{ ...LINE, message: "first\n  second\u0007\u001b[31m" }],
      }),
    );

    expect(parsed.lines[0]!.message).toBe("first\n  second[31m");
  });
});

describe("the probe's own self-test result, as a self-test", () => {
  test("each stage it ran: passed, failed with its error, or not attempted", () => {
    const selfTest: ProbeSelfTest | null =
      ProbeRecentProblemsUtil.fromSelfTestResult(
        {
          target: "https://oneuptime.example.com/probe-ingest",
          throughProxy: true,
          testedHop: "proxy.internal:3128 (the proxy)",
          dnsResolution: {
            ok: true,
            elapsedInMs: 2,
            addresses: ["10.0.0.9 (IPv4)"],
          },
          tcpConnect: {
            ok: false,
            elapsedInMs: 10002,
            error: "No TCP handshake within 10000ms",
          },
          httpRequest: {
            ok: false,
            elapsedInMs: 10004,
            error: "timeout of 10000ms exceeded",
          },
        },
        new Date("2026-12-04T10:04:00.000Z"),
      );

    expect(selfTest).toEqual({
      testedAt: "2026-12-04T10:04:00.000Z",
      throughProxy: true,
      stages: [
        {
          stage: ProbeSelfTestStageName.Dns,
          outcome: ProbeSelfTestOutcome.Passed,
          elapsedInMs: 2,
          error: null,
        },
        {
          stage: ProbeSelfTestStageName.Tcp,
          outcome: ProbeSelfTestOutcome.Failed,
          elapsedInMs: 10002,
          error: "No TCP handshake within 10000ms",
        },
        {
          stage: ProbeSelfTestStageName.Http,
          outcome: ProbeSelfTestOutcome.Failed,
          elapsedInMs: 10004,
          error: "timeout of 10000ms exceeded",
        },
      ],
    });
  });

  test("a stage the probe skipped is not attempted, even where it says ok", () => {
    const selfTest: ProbeSelfTest | null =
      ProbeRecentProblemsUtil.fromSelfTestResult(
        {
          dnsResolution: {
            ok: true,
            skipped: "Host is an IP literal, so there is no DNS step.",
          },
          tcpConnect: { ok: false, elapsedInMs: 3, error: "ECONNREFUSED" },
          tlsHandshake: {
            ok: false,
            skipped: "Not attempted: the TCP stage above never connected.",
          },
        },
        new Date("2026-12-04T10:04:00.000Z"),
      );

    expect(
      selfTest?.stages.map((stage: { outcome: string }) => {
        return stage.outcome;
      }),
    ).toEqual([
      ProbeSelfTestOutcome.Skipped,
      ProbeSelfTestOutcome.Failed,
      ProbeSelfTestOutcome.Skipped,
    ]);
  });

  test("a result with no stage - the probe could not read its own URL - is none", () => {
    expect(
      ProbeRecentProblemsUtil.fromSelfTestResult(
        { error: "Could not parse PROBE_INGEST_URL: nope" },
        new Date(),
      ),
    ).toBeNull();
  });
});

describe("what OneUptime keeps of a replica", () => {
  const FIRST: Date = new Date("2026-12-04T10:13:00.000Z");
  const SECOND: Date = new Date("2026-12-04T10:14:00.000Z");

  function merged(
    kept: ProbeReplicaRecentProblems | null,
    value: JSONObject,
    receivedAt: Date,
  ): ProbeReplicaRecentProblems {
    return ProbeRecentProblemsUtil.merge({
      kept,
      report: read(value),
      receivedAt,
    });
  }

  test("adds what is new, keeps one copy of what was sent again, and keeps the startup settings it last sent", () => {
    const first: ProbeReplicaRecentProblems = merged(null, report(), FIRST);

    const newLine: ProbeRecentLogLine = {
      time: "2026-12-04T10:13:30.000Z",
      level: ProbeRecentLogLevel.Warning,
      message: "Slow request to the OneUptime server",
    };

    const second: ProbeReplicaRecentProblems = merged(
      first,
      report({
        startupSettings: null,
        lines: [LINE, newLine as unknown as JSONObject],
        disconnections: [DISCONNECTION],
      }),
      SECOND,
    );

    expect(second.receivedAt).toBe(SECOND.toISOString());
    expect(second.lines).toEqual([
      { ...LINE, level: ProbeRecentLogLevel.Error },
      newLine,
    ]);
    expect(second.disconnections).toHaveLength(1);
    expect(second.startupSettings).toBe(first.startupSettings);
  });

  test("a disconnection sent again with its self-test replaces the copy without one", () => {
    const first: ProbeReplicaRecentProblems = merged(
      null,
      report({ disconnections: [{ ...DISCONNECTION, selfTest: null }] }),
      FIRST,
    );
    const second: ProbeReplicaRecentProblems = merged(
      first,
      report({ lines: [], disconnections: [DISCONNECTION] }),
      SECOND,
    );

    expect(second.disconnections).toHaveLength(1);
    expect(second.disconnections[0]!.selfTest).not.toBeNull();
  });

  test("keeps the latest within the bounds, oldest first", () => {
    let kept: ProbeReplicaRecentProblems | null = null;

    for (let i: number = 0; i < MAX_PROBE_DISCONNECTIONS + 3; i++) {
      const disconnection: JSONObject = {
        ...DISCONNECTION,
        from: new Date(Date.UTC(2026, 11, 4, 1, i)).toISOString(),
        to: new Date(Date.UTC(2026, 11, 4, 1, i, 30)).toISOString(),
      };

      kept = merged(
        kept,
        report({
          lines: [{ ...LINE, time: disconnection["to"], message: `line ${i}` }],
          disconnections: [disconnection],
        }),
        FIRST,
      );
    }

    const disconnections: Array<ProbeDisconnection> = kept!.disconnections;

    expect(disconnections).toHaveLength(MAX_PROBE_DISCONNECTIONS);
    expect(disconnections[0]!.from).toBe("2026-12-04T01:03:00.000Z");
    expect(kept!.lines).toHaveLength(MAX_PROBE_DISCONNECTIONS + 3);
  });

  test("another replica's record is not merged into this one's", () => {
    const other: ProbeReplicaRecentProblems = merged(
      null,
      report({ instanceId: "office-probe-other" }),
      FIRST,
    );
    const mine: ProbeReplicaRecentProblems = merged(
      other,
      report({ lines: [], disconnections: [], startupSettings: null }),
      SECOND,
    );

    expect(mine.lines).toEqual([]);
    expect(mine.startupSettings).toBeNull();
  });

  test("an answer reads back as it was kept, the replica heard from last first", () => {
    const older: ProbeReplicaRecentProblems = merged(
      null,
      report({ instanceId: "a", hostname: "probe-a" }),
      FIRST,
    );
    const newer: ProbeReplicaRecentProblems = merged(
      null,
      report({ instanceId: "b", hostname: "probe-b" }),
      SECOND,
    );

    const answer: JSONObject = ProbeRecentProblemsUtil.toAnswer({
      replicas: [older, newer],
    });

    expect(
      ProbeRecentProblemsUtil.fromAnswer(JSON.parse(JSON.stringify(answer))),
    ).toEqual({ replicas: [newer, older] });
    expect(ProbeRecentProblemsUtil.fromAnswer({ replicas: "x" })).toEqual({
      replicas: [],
    });
  });

  test("a report with nothing in it is nothing to keep", () => {
    expect(
      ProbeRecentProblemsUtil.isEmpty(
        read(report({ lines: [], disconnections: [], startupSettings: null })),
      ),
    ).toBe(true);
    expect(ProbeRecentProblemsUtil.isEmpty(read(report()))).toBe(false);
  });
});
