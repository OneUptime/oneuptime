import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ABOUT_DEVICES,
  INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX,
  INSTALLATION_HEALTH_PROBE_WORK_REFUSED_FIX,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthAnswer,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthProbeBehind,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { ProbeBehindWork } from "../../../Types/Probe/ProbeBehind";
import ProbeDevicePollCapacityUtil, {
  ProbeDevicePollCapacity,
  ProbeDevicePollCapacityVerdict,
  UNKNOWN_DEVICE_POLL_CAPACITY,
} from "../../../Types/Probe/ProbeDevicePollCapacity";
import { ProbeWorkRefusals } from "../../../Types/Probe/ProbeWorkRefusals";
import { describe, expect, test } from "@jest/globals";

/*
 * A GLOBAL PROBE BEHIND ON ITS NETWORK DEVICES, ON ONEUPTIME HEALTH, SAYS
 * WHAT TO SET (OneUptime issue #11880).
 *
 * A self-hosted server's own probes - the Helm chart's probes.<name> - are
 * global probes: they have no page in a project, and OneUptime Health is
 * where their master admins read that one is behind. Its fix said to raise
 * the probe's network device poll concurrency, never by how much. When
 * OneUptime can tell, it now says how many devices the probe polls a
 * minute against how many it needs to, and what to set: on its one copy,
 * or on the replicas the chart runs. A probe polling faster than its
 * devices come due is catching up, and nothing needs to change. While the
 * App replicas refuse the probes their work, nothing on the probe would
 * help, whatever it polled.
 */

const HOUR: number = 60 * 60 * 1000;

// The customer's probe: five copies at 25 each, 26 minutes behind.
const FIVE_COPIES: ProbeDevicePollCapacity = ProbeDevicePollCapacityUtil.assess(
  {
    deviceCount: 6000,
    pollsDuePerMinute: 1200,
    pollsPerMinute: 6000 / 31,
    copies: [1, 2, 3, 4, 5].map(() => {
      return { pollsAtOnce: 25, isSaturated: true };
    }),
  },
);

const ONE_COPY: ProbeDevicePollCapacity = ProbeDevicePollCapacityUtil.assess({
  deviceCount: 400,
  pollsDuePerMinute: 80,
  pollsPerMinute: 30,
  copies: [{ pollsAtOnce: 25, isSaturated: true }],
});

const CATCHING_UP: ProbeDevicePollCapacity = {
  verdict: ProbeDevicePollCapacityVerdict.CatchingUp,
  deviceCount: 6000,
  pollsDuePerMinute: 1200,
  pollsPerMinute: 1317,
  suggestedCopies: null,
  suggestedPollsAtOnceEach: null,
};

// Copies from before 18.3.0, which do not say how many they may poll at once.
const NO_SUGGESTION: ProbeDevicePollCapacity =
  ProbeDevicePollCapacityUtil.assess({
    deviceCount: 6000,
    pollsDuePerMinute: 1200,
    pollsPerMinute: 6000 / 31,
    copies: [],
  });

const DEVICES: InstallationHealthProbeBehind = {
  id: "33333333-3333-4333-8333-333333333333",
  name: "Probe-1",
  since: "2026-12-03T11:20:00.000Z",
  work: ProbeBehindWork.DevicePolls,
  behindByMs: 26 * 60 * 1000,
};

const DEVICES_ID: string = `${InstallationHealthFindingId.GlobalProbeDevicesBehind}-${DEVICES.id}`;

const OLD_FIX: string =
  INSTALLATION_HEALTH_WORDS[
    InstallationHealthFindingId.GlobalProbeDevicesBehind
  ].fix;

function facts(data: {
  behind: Array<InstallationHealthProbeBehind>;
  refusals?: ProbeWorkRefusals | null | undefined;
}): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    globalProbesBehind: data.behind,
    probeWorkRefusals: data.refusals,
    version: {
      current: "18.3.0",
      latest: null,
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
  };
}

function findingFor(
  capacity: ProbeDevicePollCapacity | undefined,
  data: {
    work?: ProbeBehindWork;
    refusals?: ProbeWorkRefusals | null | undefined;
  } = {},
): InstallationHealthFinding {
  const findings: Array<InstallationHealthFinding> =
    InstallationHealthUtil.probeFindings(
      facts({
        behind: [
          {
            ...DEVICES,
            work: data.work || ProbeBehindWork.DevicePolls,
            ...(capacity ? { capacity: capacity } : {}),
          },
        ],
        refusals: data.refusals,
      }),
    );

  expect(findings).toHaveLength(1);
  return findings[0]!;
}

describe("a global probe behind on its network devices, when OneUptime can tell what it needs", () => {
  test("on the replicas the Helm chart runs: how many it polls, how many it needs to, and what to set on each", () => {
    expect(FIVE_COPIES.suggestedCopies).toBe(5);
    expect(FIVE_COPIES.suggestedPollsAtOnceEach).toBe(195);

    const finding: InstallationHealthFinding = findingFor(FIVE_COPIES);

    expect(finding.id).toBe(DEVICES_ID);
    expect(finding.fix).toBe(INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX.copies);
    // The values to type, as they are typed.
    expect(finding.values["copies"]).toBe("5");
    expect(finding.values["value"]).toBe("195");
    // The counts, for the reader's language and plural.
    expect(finding.plurals).toEqual({
      behindBy: {
        count: 26,
        one: "{{count}} minute",
        other: "{{count}} minutes",
      },
      polls: { count: 190, ...INSTALLATION_HEALTH_ABOUT_DEVICES },
      due: { count: 1200, ...INSTALLATION_HEALTH_ABOUT_DEVICES },
    });
    // A terminal reads it whole, in English.
    expect(finding.fixSentence).toBe(
      "It polls about 190 devices a minute, and needs to poll about 1200 devices a minute to poll each as often as set. To keep up, set the probe's replicaCount to 5 and its networkDevicePollConcurrency to 195 in the Helm values, and give it the CPU to match.",
    );
    // What is wrong is said as before.
    expect(finding.sentence).toBe(
      "Probe-1 is behind on its network devices by 26 minutes: since 2026-12-03 11:20 UTC, they have waited more than a minute past their poll time, so they are polled less often than set.",
    );
  });

  test("on its one copy: the setting, by the Helm values or either Docker Compose probe's config.env, and the value", () => {
    expect(ONE_COPY.suggestedCopies).toBe(1);
    expect(ONE_COPY.suggestedPollsAtOnceEach).toBe(85);

    const finding: InstallationHealthFinding = findingFor(ONE_COPY);

    expect(finding.fix).toBe(INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX.oneCopy);
    expect(finding.values["value"]).toBe("85");
    expect(finding.values["copies"]).toBeUndefined();
    /*
     * Which Docker Compose probe it is, OneUptime cannot tell here: both
     * probes' settings, each with the name it goes with (#11880).
     */
    expect(finding.fixSentence).toBe(
      "It polls about 30 devices a minute, and needs to poll about 80 devices a minute to poll each as often as set. To keep up, set the probe's networkDevicePollConcurrency in the Helm values to 85, and give it the CPU to match. On Docker Compose, set GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY in config.env to 85 if GLOBAL_PROBE_1_NAME is the probe's name, or GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY if GLOBAL_PROBE_2_NAME is.",
    );
  });

  test("polling faster than its devices come due: catching up, and nothing needs to change", () => {
    const finding: InstallationHealthFinding = findingFor(CATCHING_UP);

    expect(finding.fix).toBe(
      INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX.catchingUp,
    );
    expect(finding.values["value"]).toBeUndefined();
    expect(finding.fixSentence).toBe(
      "It polls about 1300 devices a minute and needs to poll only about 1200 devices a minute to poll each as often as set, so it is catching up: nothing on it needs to change.",
    );
  });

  test("one device a minute is a device, in the one form", () => {
    const finding: InstallationHealthFinding = findingFor({
      ...ONE_COPY,
      pollsPerMinute: 1.2,
      pollsDuePerMinute: 3,
    });

    expect(finding.fixSentence).toMatch(
      /^It polls about 1 device a minute, and needs to poll about 3 devices a minute/,
    );
  });
});

describe("a global probe behind on its network devices, when OneUptime cannot tell what to set", () => {
  test.each([
    ["nothing was read", undefined],
    ["it was not known", { ...UNKNOWN_DEVICE_POLL_CAPACITY }],
    ["its copies did not say how many they may poll at once", NO_SUGGESTION],
  ])(
    "%s: its fix says to raise the setting, as before",
    (_what: string, capacity: ProbeDevicePollCapacity | undefined) => {
      const finding: InstallationHealthFinding = findingFor(capacity);

      expect(finding.fix).toBe(OLD_FIX);
      expect(Object.keys(finding.plurals || {})).toEqual(["behindBy"]);
      expect(Object.keys(finding.values).sort()).toEqual(
        ["behindBy", "probe", "time"].sort(),
      );
    },
  );

  test("while the App replicas refuse the probes their work: nothing on the probe needs to change, whatever it polled", () => {
    const finding: InstallationHealthFinding = findingFor(FIVE_COPIES, {
      refusals: {
        replicas: [
          {
            replica: "oneuptime-app-7f9c5d8b4-x2kqp:1",
            since: "2026-12-03T11:00:00.000Z",
            lastRefusingAt: "2026-12-03T12:00:00.000Z",
            isRefusingNow: true,
            asked: 90000,
            refused: 89990,
            probes: 3,
          },
        ],
        replicasReporting: 2,
      },
    });

    expect(finding.fix).toBe(INSTALLATION_HEALTH_PROBE_WORK_REFUSED_FIX);
    expect(finding.values["value"]).toBeUndefined();
    expect(Object.keys(finding.plurals || {})).toEqual(["behindBy"]);
  });

  test("a probe behind on its monitor checks keeps its own fix", () => {
    const finding: InstallationHealthFinding = findingFor(FIVE_COPIES, {
      work: ProbeBehindWork.MonitorChecks,
    });

    expect(finding.fix).toBe(
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.GlobalProbeBehind]
        .fix,
    );
    expect(finding.values["value"]).toBeUndefined();
  });
});

describe("what to set goes over the wire", () => {
  test("the Admin Dashboard reads back the fix, the values to type and the counts", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: facts({
        behind: [{ ...DEVICES, capacity: FIVE_COPIES, behindByMs: 2 * HOUR }],
      }),
      addressProof: null,
      checkedAt: "2026-12-03T12:00:00.000Z",
    });

    const read: InstallationHealthFinding = InstallationHealthUtil.parseAnswer(
      JSON.parse(JSON.stringify(answer)),
    )!.findings.find((finding: InstallationHealthFinding): boolean => {
      return finding.id === DEVICES_ID;
    })!;

    expect(read.fix).toBe(INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX.copies);
    expect(read.values["copies"]).toBe("5");
    expect(read.values["value"]).toBe("195");
    expect(read.plurals?.["polls"]).toEqual({
      count: 190,
      ...INSTALLATION_HEALTH_ABOUT_DEVICES,
    });
    expect(read.plurals?.["due"]).toEqual({
      count: 1200,
      ...INSTALLATION_HEALTH_ABOUT_DEVICES,
    });
    expect(read.fixSentence).toContain(
      "set the probe's replicaCount to 5 and its networkDevicePollConcurrency to 195",
    );
  });
});
