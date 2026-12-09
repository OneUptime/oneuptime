import InstallationHealthUtil, {
  INSTALLATION_HEALTH_COMPOSE_PROBE_FIX,
  INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthAnswer,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthProbeBehind,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { INSTALLATION_HEALTH_COMPOSE_PROBE_MORE_FIX } from "../../../Types/InstallationHealth/ProbeFixOnDeployment";
import { ProbeBehindWork } from "../../../Types/Probe/ProbeBehind";
import ProbeDevicePollCapacityUtil, {
  ProbeDevicePollCapacity,
} from "../../../Types/Probe/ProbeDevicePollCapacity";
import { describe, expect, test } from "@jest/globals";

/*
 * A DOCKER COMPOSE PROBE THAT IS BEHIND IS SENT TO ITS OWN SETTING
 * (follow-up to #12675, OneUptime issue #11880).
 *
 * docker-compose.base.yml runs two global probes, probe-1 and probe-2, each
 * set by its own settings in config.env: GLOBAL_PROBE_1_... and
 * GLOBAL_PROBE_2_.... OneUptime Health's fix for a probe that is behind
 * named GLOBAL_PROBE_1_'s, whichever probe it was, so the master admin of a
 * server whose probe-2 was behind changed probe-1, and probe-2 stayed
 * behind. Each bundled probe now says whose settings it runs by
 * (PROBE_CONFIG_ENV_PREFIX), and the fix names its own. When OneUptime
 * cannot tell - no copy of it heard from lately, a reader from before - the
 * fix names the Helm value and both probes' settings, each with the
 * GLOBAL_PROBE_n_NAME it goes with, so it never names the wrong one. The
 * Helm chart's probes and probes run by hand say how they are run, and get
 * their own (ProbeFixOnDeployment, #12962).
 */

const ONE_COPY: ProbeDevicePollCapacity = ProbeDevicePollCapacityUtil.assess({
  deviceCount: 400,
  pollsDuePerMinute: 80,
  pollsPerMinute: 30,
  copies: [{ pollsAtOnce: 25, isSaturated: true }],
});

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

const PROBE_2: InstallationHealthProbeBehind = {
  id: "44444444-4444-4444-8444-444444444444",
  name: "Probe-2",
  since: "2026-12-03T11:20:00.000Z",
  work: ProbeBehindWork.DevicePolls,
  behindByMs: 26 * 60 * 1000,
};

function facts(
  behind: Array<InstallationHealthProbeBehind>,
): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    globalProbesBehind: behind,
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
  probe: Partial<InstallationHealthProbeBehind>,
): InstallationHealthFinding {
  const findings: Array<InstallationHealthFinding> =
    InstallationHealthUtil.probeFindings(facts([{ ...PROBE_2, ...probe }]));

  expect(findings).toHaveLength(1);
  return findings[0]!;
}

describe("a Docker Compose probe that says whose settings it runs by", () => {
  test("probe-2 behind on its network devices is told to set its own setting, to the value it needs", () => {
    const finding: InstallationHealthFinding = findingFor({
      configEnvPrefix: "GLOBAL_PROBE_2",
      capacity: ONE_COPY,
    });

    expect(finding.fix).toBe(
      INSTALLATION_HEALTH_COMPOSE_PROBE_FIX.devicePollsOneCopy,
    );
    expect(finding.values["setting"]).toBe(
      "GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY",
    );
    expect(finding.values["value"]).toBe("85");
    expect(finding.fixSentence).toBe(
      "It polls about 30 devices a minute, and needs to poll about 80 devices a minute to poll each as often as set. To keep up, set GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY in config.env to 85, and give it the CPU to match.",
    );
  });

  test("probe-2 behind on its network devices, with nothing sized: raise its own setting", () => {
    const finding: InstallationHealthFinding = findingFor({
      configEnvPrefix: "GLOBAL_PROBE_2",
    });

    expect(finding.fix).toBe(INSTALLATION_HEALTH_COMPOSE_PROBE_FIX.devicePolls);
    expect(finding.fixSentence).toBe(
      "Let the probe poll more devices at once, and give it the CPU to match: raise GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY in config.env.",
    );
  });

  test("probe-2 behind on its monitors: raise its own workers", () => {
    const finding: InstallationHealthFinding = findingFor({
      configEnvPrefix: "GLOBAL_PROBE_2",
      work: ProbeBehindWork.MonitorChecks,
    });

    expect(finding.fix).toBe(
      INSTALLATION_HEALTH_COMPOSE_PROBE_FIX.monitorChecks,
    );
    expect(finding.fixSentence).toBe(
      "Give the probe more CPU and memory, or let it check more monitors at once: raise GLOBAL_PROBE_2_MONITORING_WORKERS in config.env.",
    );
  });

  test.each([
    ["sized for one copy", ProbeBehindWork.DevicePolls, ONE_COPY],
    ["not sized", ProbeBehindWork.DevicePolls, undefined],
    ["on its monitors", ProbeBehindWork.MonitorChecks, undefined],
  ])(
    "probe-2's fix, %s, never names probe-1's settings",
    (
      _what: string,
      work: ProbeBehindWork,
      capacity: ProbeDevicePollCapacity | undefined,
    ) => {
      const finding: InstallationHealthFinding = findingFor({
        configEnvPrefix: "GLOBAL_PROBE_2",
        work: work,
        capacity: capacity,
      });

      expect(finding.fixSentence).toContain("GLOBAL_PROBE_2_");
      expect(finding.fixSentence).not.toContain("GLOBAL_PROBE_1_");
    },
  );

  test("probe-1 is told its own setting too", () => {
    const finding: InstallationHealthFinding = findingFor({
      name: "Probe-1",
      configEnvPrefix: "GLOBAL_PROBE_1",
      capacity: ONE_COPY,
    });

    expect(finding.values["setting"]).toBe(
      "GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY",
    );
    expect(finding.fixSentence).not.toContain("GLOBAL_PROBE_2_");
  });

  /*
   * #12962: Docker Compose runs one copy of it, on the host's network and
   * one port, so the Helm chart's replicaCount was advice it could not
   * follow. Its own setting goes as high as one copy takes, and the rest
   * are custom probes with its ID and key, on other hosts.
   */
  test("more copies than one: its own setting on its one copy, and the rest as custom probes on other hosts, never a Helm value", () => {
    const finding: InstallationHealthFinding = findingFor({
      configEnvPrefix: "GLOBAL_PROBE_2",
      capacity: FIVE_COPIES,
    });

    expect(finding.fix).toBe(
      INSTALLATION_HEALTH_COMPOSE_PROBE_MORE_FIX.devicePollsCopies,
    );
    expect(finding.values["setting"]).toBe(
      "GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY",
    );
    expect(finding.values["copies"]).toBe(String(FIVE_COPIES.suggestedCopies));
    expect(finding.fixSentence).toContain(
      `set GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY in config.env to ${FIVE_COPIES.suggestedPollsAtOnceEach}`,
    );
    expect(finding.fixSentence).toContain("custom probes with its ID and key");
    expect(finding.fixSentence).not.toMatch(
      /Helm|replicaCount|GLOBAL_PROBE_1_/,
    );
  });
});

describe("a probe OneUptime cannot tell the settings of", () => {
  test("sized for one copy: the Helm value, then each Compose probe's setting with the name it goes with", () => {
    const finding: InstallationHealthFinding = findingFor({
      capacity: ONE_COPY,
    });

    expect(finding.fix).toBe(INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX.oneCopy);
    expect(finding.values["setting"]).toBeUndefined();
    expect(finding.fixSentence).toBe(
      "It polls about 30 devices a minute, and needs to poll about 80 devices a minute to poll each as often as set. To keep up, set the probe's networkDevicePollConcurrency in the Helm values to 85, and give it the CPU to match. On Docker Compose, set GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY in config.env to 85 if GLOBAL_PROBE_1_NAME is the probe's name, or GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY if GLOBAL_PROBE_2_NAME is.",
    );
  });

  test("behind on its network devices, not sized: the same, to raise", () => {
    const finding: InstallationHealthFinding = findingFor({});

    expect(finding.fix).toBe(
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.GlobalProbeDevicesBehind
      ].fix,
    );
    expect(finding.fixSentence).toBe(
      "Let the probe poll more devices at once, and give it the CPU to match: raise its networkDevicePollConcurrency in the Helm values. On Docker Compose, raise GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY in config.env if GLOBAL_PROBE_1_NAME is the probe's name, or GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY if GLOBAL_PROBE_2_NAME is.",
    );
  });

  test("behind on its monitors: the same, of its workers", () => {
    const finding: InstallationHealthFinding = findingFor({
      work: ProbeBehindWork.MonitorChecks,
    });

    expect(finding.fix).toBe(
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.GlobalProbeBehind]
        .fix,
    );
    expect(finding.fixSentence).toBe(
      "Give the probe more CPU and memory, or let it check more monitors at once: raise its monitoringWorkers in the Helm values. On Docker Compose, raise GLOBAL_PROBE_1_MONITORING_WORKERS in config.env if GLOBAL_PROBE_1_NAME is the probe's name, or GLOBAL_PROBE_2_MONITORING_WORKERS if GLOBAL_PROBE_2_NAME is.",
    );
  });

  test.each([
    ["a probe's own variable", "PROBE"],
    [
      "a setting, not its prefix",
      "GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY",
    ],
    ["lower case", "global_probe_2"],
    ["no number", "GLOBAL_PROBE_"],
    ["probe zero", "GLOBAL_PROBE_0"],
    ["words", "GLOBAL_PROBE_2 in config.env, or anything"],
    ["nothing", ""],
  ])(
    "one that says something else (%s) is one it cannot tell",
    (_what: string, configEnvPrefix: string) => {
      const finding: InstallationHealthFinding = findingFor({
        configEnvPrefix: configEnvPrefix,
        capacity: ONE_COPY,
      });

      expect(finding.fix).toBe(
        INSTALLATION_HEALTH_PROBE_DEVICE_POLL_FIX.oneCopy,
      );
      expect(finding.values["setting"]).toBeUndefined();
    },
  );
});

describe("its own setting goes over the wire", () => {
  test("the Admin Dashboard reads back the fix and the setting to type", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: facts([
        { ...PROBE_2, configEnvPrefix: "GLOBAL_PROBE_2", capacity: ONE_COPY },
      ]),
      addressProof: null,
      checkedAt: "2026-12-03T12:00:00.000Z",
    });

    const read: InstallationHealthFinding = InstallationHealthUtil.parseAnswer(
      JSON.parse(JSON.stringify(answer)),
    )!.findings.find((finding: InstallationHealthFinding): boolean => {
      return (
        finding.id ===
        `${InstallationHealthFindingId.GlobalProbeDevicesBehind}-${PROBE_2.id}`
      );
    })!;

    expect(read.fix).toBe(
      INSTALLATION_HEALTH_COMPOSE_PROBE_FIX.devicePollsOneCopy,
    );
    expect(read.values["setting"]).toBe(
      "GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY",
    );
    expect(read.values["value"]).toBe("85");
  });
});
