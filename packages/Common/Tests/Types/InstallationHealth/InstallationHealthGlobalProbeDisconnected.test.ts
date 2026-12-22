import { describe, expect, test } from "@jest/globals";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  INSTALLATION_HEALTH_GLOBAL_PROBE_DISCONNECTED_WORDS,
  INSTALLATION_HEALTH_UNUSED_GLOBAL_PROBE_FIX,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { ONEUPTIME_HEALTH_GUIDES } from "../../../Types/InstallationHealth/InstallationHealthGuides";
import {
  DisconnectedGlobalProbe,
  GlobalProbesDisconnected,
} from "../../../Types/Probe/GlobalProbesDisconnected";

/*
 * ONEUPTIME HEALTH NAMES A GLOBAL PROBE THAT STOPPED REPORTING WHILE
 * ANOTHER STILL REPORTS (#12953).
 *
 * Each one is a finding of its own, with when it last reported and what it
 * leaves of its monitors: something to fix while a monitor of its is
 * checked by no other probe, worth a look otherwise. While none reports,
 * the server setup checklist says so, as it did before, and nothing else.
 */

const PROBE_1: string = "11111111-1111-4111-8111-111111111111";
const PROBE_2: string = "22222222-2222-4222-8222-222222222222";
const PROBE_3: string = "33333333-3333-4333-8333-333333333333";

// Stopped at 11:54 UTC.
const STOPPED_AT: string = "2026-12-04T11:54:00.000Z";

const probe2: (data: {
  monitors: number;
  unchecked: number;
}) => DisconnectedGlobalProbe = (data: {
  monitors: number;
  unchecked: number;
}): DisconnectedGlobalProbe => {
  return {
    id: PROBE_2,
    name: "Probe-2",
    lastAlive: STOPPED_AT,
    monitors: data.monitors,
    unchecked: data.unchecked,
  };
};

// A server with nothing wrong, Probe-1 reporting, and these stopped.
const facts: (
  globalProbesDisconnected: GlobalProbesDisconnected | null | undefined,
) => InstallationHealthFacts = (
  globalProbesDisconnected: GlobalProbesDisconnected | null | undefined,
): InstallationHealthFacts => {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    version: {
      current: "14.0.108",
      latest: "14.0.108",
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    globalProbesDisconnected: globalProbesDisconnected,
  };
};

const findingsOf: (
  disconnected: Array<DisconnectedGlobalProbe>,
  reporting?: Array<{ id: string; name: string }>,
) => Array<InstallationHealthFinding> = (
  disconnected: Array<DisconnectedGlobalProbe>,
  reporting?: Array<{ id: string; name: string }>,
): Array<InstallationHealthFinding> => {
  return InstallationHealthUtil.globalProbeDisconnectedFindings(
    facts({
      disconnected: disconnected,
      reporting: reporting || [{ id: PROBE_1, name: "Probe-1" }],
    }),
  );
};

describe("a global probe that stopped reporting while another still reports", () => {
  test("names it, when it last reported, and how many monitors only it checks: something to fix", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf([
      probe2({ monitors: 15, unchecked: 12 }),
    ]);

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      id: `${InstallationHealthFindingId.GlobalProbeDisconnected}-${PROBE_2}`,
      level: InstallationHealthLevel.Fix,
      title: "Global probes",
      words:
        INSTALLATION_HEALTH_WORDS[
          InstallationHealthFindingId.GlobalProbeDisconnected
        ].words,
      fix: INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.GlobalProbeDisconnected
      ].fix,
      times: { time: STOPPED_AT },
      adminPath: INSTALLATION_HEALTH_ADMIN_PATHS.globalProbes,
      guidePath: ONEUPTIME_HEALTH_GUIDES.globalProbeDisconnected,
    });
    expect(findings[0]!.sentence).toBe(
      "Global probe Probe-2 has not reported since 2026-12-04 11:54 UTC. 12 monitors are checked by no other probe, and 3 monitors are checked from fewer probes than set.",
    );
    expect(findings[0]!.fixSentence).toBe(
      "Start the probe again (its log says why it stopped), or move its monitors to another probe with Move Monitors under Settings > Global Probes, and delete it.",
    );
    // The reader's language and plural, in the Admin Dashboard.
    expect(findings[0]!.plurals).toEqual({
      unchecked: {
        count: 12,
        one: "{{count}} monitor is checked by no other probe",
        other: "{{count}} monitors are checked by no other probe",
      },
      fewer: {
        count: 3,
        one: "{{count}} monitor is checked from fewer probes than set",
        other: "{{count}} monitors are checked from fewer probes than set",
      },
    });
    expect(INSTALLATION_HEALTH_ADMIN_PATHS.globalProbes).toBe(
      "/admin/settings/probes",
    );
    /*
     * Its guide is its entry's, a section of the OneUptime Health page with
     * the commands for Docker Compose and Kubernetes (#12794), which
     * InstallationHealthGuides.test.ts holds to the docs.
     */
    expect(ONEUPTIME_HEALTH_GUIDES.globalProbeDisconnected).toBe(
      "/docs/self-hosted/oneuptime-health#a-global-probe-stopped-reporting",
    );
    expect(
      INSTALLATION_HEALTH_WORDS[
        InstallationHealthFindingId.GlobalProbeDisconnected
      ].guide,
    ).toBe(ONEUPTIME_HEALTH_GUIDES.globalProbeDisconnected);
  });

  test("only monitors no other probe checks: something to fix, and only that is said", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf([
      probe2({ monitors: 1, unchecked: 1 }),
    ]);

    expect(findings[0]!.level).toBe(InstallationHealthLevel.Fix);
    expect(findings[0]!.words).toBe(
      INSTALLATION_HEALTH_GLOBAL_PROBE_DISCONNECTED_WORDS.unchecked,
    );
    expect(findings[0]!.sentence).toBe(
      "Global probe Probe-2 has not reported since 2026-12-04 11:54 UTC. 1 monitor is checked by no other probe.",
    );
  });

  test("its monitors all checked by another probe too: worth a look", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf([
      probe2({ monitors: 4, unchecked: 0 }),
    ]);

    expect(findings[0]!.level).toBe(InstallationHealthLevel.Warn);
    expect(findings[0]!.words).toBe(
      INSTALLATION_HEALTH_GLOBAL_PROBE_DISCONNECTED_WORDS.fewer,
    );
    expect(findings[0]!.sentence).toBe(
      "Global probe Probe-2 has not reported since 2026-12-04 11:54 UTC. 4 monitors are checked from fewer probes than set.",
    );
  });

  test("no monitor uses it: worth a look, and the fix offers to delete it", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf([
      probe2({ monitors: 0, unchecked: 0 }),
    ]);

    expect(findings[0]!.level).toBe(InstallationHealthLevel.Warn);
    expect(findings[0]!.words).toBe(
      INSTALLATION_HEALTH_GLOBAL_PROBE_DISCONNECTED_WORDS.unused,
    );
    expect(findings[0]!.sentence).toBe(
      "Global probe Probe-2 has not reported since 2026-12-04 11:54 UTC, and no monitor uses it.",
    );
    expect(findings[0]!.fix).toBe(INSTALLATION_HEALTH_UNUSED_GLOBAL_PROBE_FIX);
    expect(findings[0]!.plurals).toBeUndefined();
  });

  test("each one stopped is named once, the one stopped longest first", () => {
    const findings: Array<InstallationHealthFinding> = findingsOf([
      probe2({ monitors: 2, unchecked: 0 }),
      {
        id: PROBE_3,
        name: "Probe-3",
        lastAlive: "2026-12-04T10:00:00.000Z",
        monitors: 2,
        unchecked: 2,
      },
    ]);

    expect(
      findings.map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toEqual([
      `${InstallationHealthFindingId.GlobalProbeDisconnected}-${PROBE_3}`,
      `${InstallationHealthFindingId.GlobalProbeDisconnected}-${PROBE_2}`,
    ]);
  });

  test("with every global probe stopped, nothing is said here: the setup checklist says it, as before", () => {
    expect(findingsOf([probe2({ monitors: 15, unchecked: 15 })], [])).toEqual(
      [],
    );
  });

  test("nothing is said while they were not read", () => {
    expect(
      InstallationHealthUtil.globalProbeDisconnectedFindings(facts(null)),
    ).toEqual([]);
    expect(
      InstallationHealthUtil.globalProbeDisconnectedFindings(facts(undefined)),
    ).toEqual([]);
  });

  test("is among the server's findings, worst first", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        facts({
          disconnected: [probe2({ monitors: 15, unchecked: 12 })],
          reporting: [{ id: PROBE_1, name: "Probe-1" }],
        }),
      );

    expect(
      findings.map((finding: InstallationHealthFinding): string => {
        return `${finding.level} ${finding.id}`;
      }),
    ).toEqual([
      `${InstallationHealthLevel.Fix} ${InstallationHealthFindingId.GlobalProbeDisconnected}-${PROBE_2}`,
    ]);
  });
});
