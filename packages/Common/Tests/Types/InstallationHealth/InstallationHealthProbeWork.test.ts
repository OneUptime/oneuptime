import InstallationHealthUtil, {
  INSTALLATION_HEALTH_BEHIND_BY,
  INSTALLATION_HEALTH_PROBE_BEHIND_BY_WORDS,
  INSTALLATION_HEALTH_PROBE_WORK_REFUSED_FIX,
  INSTALLATION_HEALTH_PROBES,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthAnswer,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
  InstallationHealthProbeBehind,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { ProbeBehindWork } from "../../../Types/Probe/ProbeBehind";
import {
  ProbeWorkRefusal,
  ProbeWorkRefusals,
} from "../../../Types/Probe/ProbeWorkRefusals";
import { describe, expect, test } from "@jest/globals";

/*
 * ONEUPTIME HEALTH SAYS HOW FAR BEHIND A GLOBAL PROBE IS, AND WHEN THE APP
 * REPLICAS STOP HANDING THE PROBES THEIR WORK (OneUptime issues #11543,
 * #11323, #11322).
 *
 *   - A global probe's finding, monitor checks or network device polls, says
 *     how far behind it is once that is known ("behind by 11 hours"), as a
 *     count the Admin Dashboard words in the reader's plural; and since when
 *     as a time the Admin Dashboard writes in the reader's zone and on their
 *     clock. A terminal reads both in English, the time in UTC. While no due
 *     time is kept, since when only, as before.
 *   - App replicas that answer most of the probes' requests for work busy
 *     now are a finding to fix, naming them, since when and how many probes
 *     they refused; and while they do, a behind global probe's fix is not
 *     its settings - nothing on the probe would help.
 *   - The counts and times go over the wire, and are read back strictly.
 */

const HOUR: number = 60 * 60 * 1000;
const MINUTE: number = 60 * 1000;

function facts(
  data: {
    behind?: Array<InstallationHealthProbeBehind> | undefined;
    refusals?: ProbeWorkRefusals | null | undefined;
  } = {},
): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    globalProbesBehind: data.behind || [],
    probeWorkRefusals: data.refusals,
    version: {
      current: "18.1.0",
      latest: null,
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
  };
}

const PROBE: InstallationHealthProbeBehind = {
  id: "11111111-1111-4111-8111-111111111111",
  name: "Probe-1",
  since: "2026-11-27T04:10:00.000Z",
  work: ProbeBehindWork.MonitorChecks,
  behindByMs: 11 * HOUR + 50 * MINUTE,
};

function refusal(data: Partial<ProbeWorkRefusal> = {}): ProbeWorkRefusal {
  return {
    replica: "oneuptime-app-7f9c5d8b4-x2kqp:1",
    since: "2026-11-27T04:09:46.000Z",
    lastRefusingAt: "2026-11-27T16:00:00.000Z",
    isRefusingNow: true,
    asked: 90000,
    refused: 89990,
    probes: 57,
    ...data,
  };
}

function only(
  findings: Array<InstallationHealthFinding>,
): InstallationHealthFinding {
  expect(findings).toHaveLength(1);
  return findings[0]!;
}

describe("how far behind a global probe is (#11543)", () => {
  test("its monitor checks: behind by 11 hours, a count in the reader's plural, and since when a time in theirs", () => {
    const finding: InstallationHealthFinding = only(
      InstallationHealthUtil.probeFindings(facts({ behind: [PROBE] })),
    );

    expect(finding.id).toBe(
      `${InstallationHealthFindingId.GlobalProbeBehind}-${PROBE.id}`,
    );
    expect(finding.level).toBe(InstallationHealthLevel.Warn);
    expect(finding.words).toBe(
      INSTALLATION_HEALTH_PROBE_BEHIND_BY_WORDS[ProbeBehindWork.MonitorChecks],
    );
    expect(finding.plurals).toEqual({
      behindBy: { count: 11, one: "{{count}} hour", other: "{{count}} hours" },
    });
    expect(finding.times).toEqual({ time: PROBE.since });
    // A terminal reads it whole, in English and UTC.
    expect(finding.sentence).toBe(
      "Probe-1 is behind by 11 hours: since 2026-11-27 04:10 UTC, its monitors have waited more than a minute past their check time, so they are checked less often than set.",
    );
    expect(finding.values).toEqual({
      probe: "Probe-1",
      behindBy: "11 hours",
      time: "2026-11-27 04:10 UTC",
    });
  });

  test("its network device polls the same, in their own words and fix", () => {
    const finding: InstallationHealthFinding = only(
      InstallationHealthUtil.probeFindings(
        facts({
          behind: [
            { ...PROBE, work: ProbeBehindWork.DevicePolls, behindByMs: HOUR },
          ],
        }),
      ),
    );

    expect(finding.id).toBe(
      `${InstallationHealthFindingId.GlobalProbeDevicesBehind}-${PROBE.id}`,
    );
    expect(finding.sentence).toBe(
      "Probe-1 is behind on its network devices by 1 hour: since 2026-11-27 04:10 UTC, they have waited more than a minute past their poll time, so they are polled less often than set.",
    );
    expect(finding.fix).toBe(
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.GlobalProbeDevicesBehind
      ].fix,
    );
  });

  test.each([
    [61 * 1000, "minute", 1, "1 minute"],
    [15 * MINUTE, "minute", 15, "15 minutes"],
    [47 * HOUR, "hour", 47, "47 hours"],
    [50 * HOUR, "day", 2, "2 days"],
  ])(
    "%i ms behind is counted in %s: %s",
    (behindByMs: number, unit: string, count: number, english: string) => {
      const finding: InstallationHealthFinding = only(
        InstallationHealthUtil.probeFindings(
          facts({ behind: [{ ...PROBE, behindByMs }] }),
        ),
      );

      expect(finding.plurals?.["behindBy"]).toEqual({
        count: count,
        ...INSTALLATION_HEALTH_BEHIND_BY[unit as "minute" | "hour" | "day"],
      });
      expect(finding.values["behindBy"]).toBe(english);
    },
  );

  test("while no due time is kept, since when only, as before", () => {
    for (const behindByMs of [undefined, 0, -5, Number.NaN]) {
      const finding: InstallationHealthFinding = only(
        InstallationHealthUtil.probeFindings(
          facts({ behind: [{ ...PROBE, behindByMs }] }),
        ),
      );

      expect(finding.words).toBe(
        INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.GlobalProbeBehind]
          .words,
      );
      expect(finding.plurals).toBeUndefined();
      expect(finding.sentence).toBe(
        "Probe-1 is behind: since 2026-11-27 04:10 UTC, its monitors have waited more than a minute past their check time, so they are checked less often than set.",
      );
    }
  });

  test("a time it cannot read is said as before, and is no time for the reader to write", () => {
    const finding: InstallationHealthFinding = only(
      InstallationHealthUtil.probeFindings(
        facts({ behind: [{ ...PROBE, since: "soon" }] }),
      ),
    );

    expect(finding.times).toBeUndefined();
    expect(finding.values["time"]).toBe("an unknown date");
  });
});

describe("App replicas that refuse the probes their work (#11323)", () => {
  test("one refusing now is a finding to fix: which, since when, how many probes - first, before the probes behind", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        facts({
          behind: [PROBE],
          refusals: { replicas: [refusal()], replicasReporting: 3 },
        }),
      );

    expect(
      findings.map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toEqual([
      InstallationHealthFindingId.ProbeWorkRefused,
      `${InstallationHealthFindingId.GlobalProbeBehind}-${PROBE.id}`,
    ]);

    const work: InstallationHealthFinding = findings[0]!;

    expect(work.level).toBe(InstallationHealthLevel.Fix);
    expect(work.title).toBe("Probe scheduling");
    expect(work.values["replicas"]).toBe("oneuptime-app-7f9c5d8b4-x2kqp:1");
    expect(work.plurals).toEqual({
      probes: { count: 57, ...INSTALLATION_HEALTH_PROBES },
    });
    expect(work.times).toEqual({ time: "2026-11-27T04:09:46.000Z" });
    expect(work.sentence).toBe(
      "Since 2026-11-27 04:09 UTC, most of the probes' requests for work have been answered busy by oneuptime-app-7f9c5d8b4-x2kqp:1, which refused 57 probes their work: their monitors are checked late, or not at all.",
    );
    expect(work.fixSentence).toBe(
      "Restart the App replicas it names, and look in their log for the Probe alarm lines. If they are only short of slots, raise PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS: /metrics/probe-scheduling shows how each replica hands out probe work.",
    );
  });

  test("while they refuse, a behind global probe is not told to be resized: nothing on it would help", () => {
    const probeFindings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        facts({
          behind: [PROBE, { ...PROBE, work: ProbeBehindWork.DevicePolls }],
          refusals: { replicas: [refusal()], replicasReporting: 3 },
        }),
      ).filter((finding: InstallationHealthFinding): boolean => {
        return finding.id.startsWith("global-probe");
      });

    expect(probeFindings).toHaveLength(2);

    for (const finding of probeFindings) {
      expect(finding.fix).toBe(INSTALLATION_HEALTH_PROBE_WORK_REFUSED_FIX);
      expect(finding.fixSentence).not.toMatch(/WORKERS|CONCURRENCY|CPU/);
    }
  });

  test("several replicas are named together, since the first began, and the most probes any one refused", () => {
    const work: InstallationHealthFinding = only(
      InstallationHealthUtil.probeWorkFindings(
        facts({
          refusals: {
            replicas: [
              refusal({
                replica: "app-a:1",
                since: "2026-11-27T04:09:46.000Z",
                probes: 40,
              }),
              refusal({
                replica: "app-b:1",
                since: "2026-11-27T04:11:00.000Z",
                probes: 57,
              }),
            ],
            replicasReporting: 3,
          },
        }),
      ),
    );

    expect(work.values["replicas"]).toBe("app-a:1, app-b:1");
    expect(work.plurals?.["probes"]?.count).toBe(57);
    expect(work.times).toEqual({ time: "2026-11-27T04:09:46.000Z" });
  });

  test("one probe is a probe", () => {
    const work: InstallationHealthFinding = only(
      InstallationHealthUtil.probeWorkFindings(
        facts({
          refusals: {
            replicas: [refusal({ probes: 1 })],
            replicasReporting: 1,
          },
        }),
      ),
    );

    expect(work.sentence).toContain("which refused 1 probe their work");
  });

  test("a replica that has stopped refusing, App replicas that could not be read, and none at all are no finding, and the probe's own fix stands", () => {
    for (const refusals of [
      {
        replicas: [refusal({ isRefusingNow: false })],
        replicasReporting: 2,
      },
      null,
      undefined,
      { replicas: [], replicasReporting: 2 },
    ]) {
      const findings: Array<InstallationHealthFinding> =
        InstallationHealthUtil.evaluate(
          facts({ behind: [PROBE], refusals: refusals }),
        );

      expect(findings).toHaveLength(1);
      expect(findings[0]!.fix).toBe(
        INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.GlobalProbeBehind]
          .fix,
      );
    }
  });
});

describe("over the wire", () => {
  function roundTrip(
    value: InstallationHealthAnswer,
  ): InstallationHealthAnswer | null {
    return InstallationHealthUtil.parseAnswer(
      JSON.parse(JSON.stringify(value)),
    );
  }

  test("the counts and times are read back as they were sent", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: facts({
        behind: [PROBE],
        refusals: { replicas: [refusal()], replicasReporting: 3 },
      }),
      addressProof: null,
      checkedAt: "2026-11-27T16:01:00.000Z",
    });

    expect(roundTrip(answer)?.findings).toEqual(answer.findings);
  });

  test("anything else in them is left out, and a finding without them reads as before", () => {
    const answer: InstallationHealthAnswer | null =
      InstallationHealthUtil.parseAnswer({
        findings: [
          {
            id: "global-probe-behind-1",
            level: "warn",
            title: "Global probes",
            words:
              "{{probe}} is behind by {{behindBy}}: since {{time}}, its monitors have waited more than a minute past their check time, so they are checked less often than set.",
            fix: null,
            values: { probe: "Probe-1", behindBy: "3 hours", time: "x" },
            plurals: {
              behindBy: {
                count: 3,
                one: "{{count}} hour",
                other: "{{count}} hours",
              },
              negative: { count: -1, one: "a", other: "b" },
              fraction: { count: 1.5, one: "a", other: "b" },
              noWords: { count: 3 },
              notAnObject: "3 hours",
            },
            times: {
              time: "2026-11-27T04:10:00.000Z",
              garbled: "tomorrow",
              number: 7,
            },
          },
          {
            id: "postgres",
            level: "fix",
            title: "PostgreSQL",
            words: "PostgreSQL does not answer.",
            fix: null,
          },
        ],
      });

    const behind: InstallationHealthFinding | undefined = answer?.findings.find(
      (finding: InstallationHealthFinding): boolean => {
        return finding.id === "global-probe-behind-1";
      },
    );
    const postgres: InstallationHealthFinding | undefined =
      answer?.findings.find((finding: InstallationHealthFinding): boolean => {
        return finding.id === "postgres";
      });

    expect(behind?.plurals).toEqual({
      behindBy: { count: 3, one: "{{count}} hour", other: "{{count}} hours" },
    });
    expect(behind?.times).toEqual({ time: "2026-11-27T04:10:00.000Z" });
    expect(postgres?.plurals).toBeUndefined();
    expect(postgres?.times).toBeUndefined();
  });
});
