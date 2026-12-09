import { describe, expect, test } from "@jest/globals";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
  InstallationHealthValkeySnapshot,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { ONEUPTIME_HEALTH_GUIDES } from "../../../Types/InstallationHealth/InstallationHealthGuides";
import ReceivingHistoryUtil, {
  ReceivingHistory,
  ReceivingHistoryLossRecord,
} from "../../../Types/InstallationHealth/ReceivingHistory";
import { INSTALLATION_HEALTH_VALKEY_RESTARTED } from "../../../Types/InstallationHealth/ValkeyFindings";
import ValkeyRestartUtil, {
  VALKEY_RESTART_RECORD_MARGIN_MS,
  VALKEY_RESTART_TOLD_FOR_SECONDS,
  ValkeyRestart,
} from "../../../Types/InstallationHealth/ValkeyRestart";
import { TelemetryIngestLossReason } from "../../../Types/Telemetry/TelemetryIngestLossReason";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { ReceivingPeriod } from "../../../Utils/Telemetry/ReceivingGaps";

/*
 * #12773: Valkey keeps nothing on disk by default, so a Valkey that
 * restarts comes back without the jobs queued in it - notifications not yet
 * sent, workflow runs, retries - and nothing said so. OneUptime Health now
 * says, for a day, that the Valkey holding the queues restarted and when,
 * and whether it kept them (an append-only file). Valkey's first start, on a
 * new install, is no restart.
 *
 * #13097: with the queues on a Valkey of their own, the main Valkey was no
 * longer watched, though a restart empties it of push notifications whose
 * delivery is not checked yet, locks, counts and caches. Each Valkey's
 * restart is now told under its own id, in its own words.
 */

const SECOND: number = 1000;
const MINUTE: number = 60 * SECOND;
const HOUR: number = 60 * MINUTE;
const DAY: number = 24 * HOUR;
const NOW: Date = new Date("2026-12-04T12:00:00.000Z");

const at: (offsetMs: number) => Date = (offsetMs: number): Date => {
  return new Date(NOW.getTime() + offsetMs);
};

// The receiving record over the last day, as the doctor reads it.
const history: (data?: {
  recordSince?: number;
  losses?: Array<ReceivingHistoryLossRecord>;
}) => ReceivingHistory = (
  data: {
    recordSince?: number;
    losses?: Array<ReceivingHistoryLossRecord>;
  } = {},
): ReceivingHistory => {
  const periods: Array<ReceivingPeriod> = [
    { startedAt: at(data.recordSince ?? -30 * DAY), lastReceivingAt: at(0) },
  ];

  return ReceivingHistoryUtil.fromLedgers({
    days: 1,
    now: NOW,
    periods: periods,
    latestReceivingAt: at(0),
    losses: data.losses || [],
  });
};

// The queues' Valkey lost what it held, as a process saw it at `seenAt`.
const queueLost: (seenAt: number) => ReceivingHistoryLossRecord = (
  seenAt: number,
): ReceivingHistoryLossRecord => {
  return {
    startedAt: at(seenAt - MINUTE),
    lastLostAt: at(seenAt),
    lostBatches: 0,
    reasons: { [TelemetryIngestLossReason.QueueLost]: 1 },
  };
};

const valkey: (
  snapshot: InstallationHealthValkeySnapshot,
) => InstallationHealthValkeySnapshot = (
  snapshot: InstallationHealthValkeySnapshot,
): InstallationHealthValkeySnapshot => {
  return {
    usedMemoryInBytes: 10,
    maxMemoryInBytes: 1000,
    maxMemoryPolicy: "noeviction",
    evictedKeys: 0,
    rejectedConnections: 0,
    isAofEnabled: false,
    ...snapshot,
  };
};

// A server with nothing else wrong.
const facts: (
  overrides?: Partial<InstallationHealthFacts>,
) => InstallationHealthFacts = (
  overrides: Partial<InstallationHealthFacts> = {},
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
    ...overrides,
  };
};

const restartFindings: (
  overrides: Partial<InstallationHealthFacts>,
) => Array<InstallationHealthFinding> = (
  overrides: Partial<InstallationHealthFacts>,
): Array<InstallationHealthFinding> => {
  return InstallationHealthUtil.evaluate(facts(overrides)).filter(
    (finding: InstallationHealthFinding): boolean => {
      return finding.id.startsWith(InstallationHealthFindingId.ValkeyRestarted);
    },
  );
};

describe("ValkeyRestartUtil: when the Valkey that holds the queues restarted", () => {
  test("a Valkey up for three hours restarted three hours before the record was read", () => {
    expect(
      ValkeyRestartUtil.getRestart({
        uptimeInSeconds: 3 * 60 * 60,
        isAofEnabled: false,
        history: history(),
      }),
    ).toEqual({ restartedAt: at(-3 * HOUR), isKept: false });
  });

  test("it is told for a day, to the second", () => {
    const restart: (uptimeInSeconds: number) => ValkeyRestart | null = (
      uptimeInSeconds: number,
    ): ValkeyRestart | null => {
      return ValkeyRestartUtil.getRestart({
        uptimeInSeconds: uptimeInSeconds,
        isAofEnabled: false,
        history: history(),
      });
    };

    expect(VALKEY_RESTART_TOLD_FOR_SECONDS).toBe(24 * 60 * 60);
    expect(restart(VALKEY_RESTART_TOLD_FOR_SECONDS - 1)?.restartedAt).toEqual(
      at(-DAY + SECOND),
    );
    expect(restart(VALKEY_RESTART_TOLD_FOR_SECONDS)).toBeNull();
    expect(restart(40 * 24 * 60 * 60)).toBeNull();
  });

  test("with an append-only file it kept the queued jobs", () => {
    expect(
      ValkeyRestartUtil.getRestart({
        uptimeInSeconds: 600,
        isAofEnabled: true,
        history: history(),
      }),
    ).toEqual({ restartedAt: at(-10 * MINUTE), isKept: true });
  });

  test("an append-only file did not keep them when a process saw the queues lose what they held after the restart", () => {
    // The restart that turned the file on starts empty.
    expect(
      ValkeyRestartUtil.getRestart({
        uptimeInSeconds: 600,
        isAofEnabled: true,
        history: history({ losses: [queueLost(-9 * MINUTE)] }),
      })?.isKept,
    ).toBe(false);

    // A loss before this restart says nothing of it.
    expect(
      ValkeyRestartUtil.getRestart({
        uptimeInSeconds: 600,
        isAofEnabled: true,
        history: history({ losses: [queueLost(-3 * HOUR)] }),
      })?.isKept,
    ).toBe(true);
  });

  test("Valkey's first start on a new install is no restart: OneUptime began its record after it", () => {
    // Valkey started 20 minutes ago; OneUptime first recorded 18 minutes ago.
    expect(
      ValkeyRestartUtil.getRestart({
        uptimeInSeconds: 20 * 60,
        isAofEnabled: false,
        history: history({ recordSince: -18 * MINUTE }),
      }),
    ).toBeNull();

    // Within the margin, either side: two clocks.
    expect(
      ValkeyRestartUtil.getRestart({
        uptimeInSeconds: 20 * 60,
        isAofEnabled: false,
        history: history({ recordSince: -22 * MINUTE }),
      }),
    ).toBeNull();

    // A record begun well before it: a restart, on an install hours old.
    expect(
      ValkeyRestartUtil.getRestart({
        uptimeInSeconds: 20 * 60,
        isAofEnabled: false,
        history: history({
          recordSince: -20 * MINUTE - VALKEY_RESTART_RECORD_MARGIN_MS,
        }),
      })?.restartedAt,
    ).toEqual(at(-20 * MINUTE));
  });

  test("a Valkey that holds no queues kept what it held when it keeps an append-only file, whatever the queues lost (#13097)", () => {
    // The queues' losses are of the queue Valkey, not of this one.
    expect(
      ValkeyRestartUtil.getRestart({
        uptimeInSeconds: 600,
        isAofEnabled: true,
        history: history({ losses: [queueLost(-9 * MINUTE)] }),
        holdsQueues: false,
      }),
    ).toEqual({ restartedAt: at(-10 * MINUTE), isKept: true });

    expect(
      ValkeyRestartUtil.getRestart({
        uptimeInSeconds: 600,
        isAofEnabled: false,
        history: history(),
        holdsQueues: false,
      })?.isKept,
    ).toBe(false);

    // Left out, it is the Valkey that holds the queues, as before.
    expect(
      ValkeyRestartUtil.getRestart({
        uptimeInSeconds: 600,
        isAofEnabled: true,
        history: history({ losses: [queueLost(-9 * MINUTE)] }),
      })?.isKept,
    ).toBe(false);
  });

  test("nothing is told when it cannot be: no record, no uptime, or an uptime of 0 (INFO without it)", () => {
    for (const uptimeInSeconds of [undefined, null, 0, -5, Number.NaN]) {
      expect(
        ValkeyRestartUtil.getRestart({
          uptimeInSeconds: uptimeInSeconds,
          isAofEnabled: false,
          history: history(),
        }),
      ).toBeNull();
    }

    expect(
      ValkeyRestartUtil.getRestart({
        uptimeInSeconds: 600,
        isAofEnabled: false,
        history: null,
      }),
    ).toBeNull();

    // A record that holds nothing at all.
    expect(
      ValkeyRestartUtil.getRestart({
        uptimeInSeconds: 600,
        isAofEnabled: false,
        history: ReceivingHistoryUtil.fromLedgers({
          days: 1,
          now: NOW,
          periods: [],
          latestReceivingAt: null,
          losses: [],
        }),
      }),
    ).toBeNull();
  });
});

describe("the valkey-restarted finding", () => {
  test("after a restart without an append-only file: when, that the queued jobs were lost, and the fix for this install", () => {
    const [finding, ...others] = restartFindings({
      valkeyHealth: valkey({ uptimeInSeconds: 3 * 60 * 60 }),
      receivingHistory: history(),
      installKind: ServerInstallKind.DockerCompose,
    });

    expect(others).toEqual([]);
    expect(finding!.id).toBe(InstallationHealthFindingId.ValkeyRestarted);
    expect(finding!.level).toBe(InstallationHealthLevel.Warn);
    expect(finding!.title).toBe("Valkey restarted");
    expect(finding!.words).toBe(
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ValkeyRestarted]
        .words,
    );
    expect(finding!.sentence).toBe(
      `Valkey restarted at ${InstallationHealthUtil.formatTime(at(-3 * HOUR).toISOString())} and came back empty, so the jobs queued in it then were lost, such as notifications not yet sent, workflow runs and retries. Scheduled jobs came back by themselves.`,
    );
    expect(finding!.fixSentence).toContain("VALKEY_APPEND_ONLY=yes");
    expect(finding!.fixSentence).not.toContain("helm upgrade");
    expect(finding!.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.redis);
    expect(finding!.guidePath).toBe(ONEUPTIME_HEALTH_GUIDES.valkeyRestarted);
  });

  test("on Kubernetes, the fix is the chart's persistence", () => {
    const [finding] = restartFindings({
      valkeyHealth: valkey({ uptimeInSeconds: 3 * 60 * 60 }),
      receivingHistory: history(),
      installKind: ServerInstallKind.Kubernetes,
    });

    expect(finding!.fixSentence).toContain(
      "valkey.master.persistence.enabled: true",
    );
    expect(finding!.fixSentence).not.toContain("VALKEY_APPEND_ONLY");
  });

  test("never says the schedules stopped: they come back by themselves", () => {
    const [finding] = restartFindings({
      valkeyHealth: valkey({ uptimeInSeconds: 600 }),
      receivingHistory: history(),
    });

    expect(finding!.sentence).toContain(
      "Scheduled jobs came back by themselves.",
    );
    expect(finding!.sentence).not.toMatch(/cron|schedules? (stop|stopped)/i);
  });

  test("with VALKEY_APPEND_ONLY=yes, it says the queued jobs were kept", () => {
    const [finding] = restartFindings({
      valkeyHealth: valkey({ uptimeInSeconds: 600, isAofEnabled: true }),
      receivingHistory: history(),
    });

    expect(finding!.level).toBe(InstallationHealthLevel.Warn);
    expect(finding!.words).toBe(INSTALLATION_HEALTH_VALKEY_RESTARTED.kept);
    expect(finding!.sentence).toContain("the jobs queued in it were kept");
    expect(finding!.fix).toBe(INSTALLATION_HEALTH_VALKEY_RESTARTED.keptFix);
  });

  test("with an append-only file that did not keep them, it says they were lost, and not to turn it on", () => {
    const [finding] = restartFindings({
      valkeyHealth: valkey({ uptimeInSeconds: 600, isAofEnabled: true }),
      receivingHistory: history({ losses: [queueLost(-9 * MINUTE)] }),
    });

    expect(finding!.words).toBe(
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ValkeyRestarted]
        .words,
    );
    expect(finding!.fix).toBe(INSTALLATION_HEALTH_VALKEY_RESTARTED.withFileFix);
  });

  test("with a queue Valkey of its own, each Valkey's restart is told under its own id, in its own words (#13097)", () => {
    const findings: Array<InstallationHealthFinding> = restartFindings({
      isQueueValkeySeparate: true,
      valkeyHealth: valkey({ uptimeInSeconds: 600 }),
      queueValkeyHealth: valkey({ uptimeInSeconds: 2 * 60 * 60 }),
      receivingHistory: history(),
      installKind: ServerInstallKind.DockerCompose,
    });

    expect(
      findings.map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toEqual([
      InstallationHealthFindingId.ValkeyRestarted,
      `${InstallationHealthFindingId.ValkeyRestarted}-queue`,
    ]);

    const [main, queue] = findings;

    // The main Valkey: what it lost, and no queued job.
    expect(main!.level).toBe(InstallationHealthLevel.Warn);
    expect(main!.title).toBe("Valkey restarted");
    expect(main!.words).toBe(INSTALLATION_HEALTH_VALKEY_RESTARTED.cache);
    expect(main!.sentence).toBe(
      `Valkey restarted at ${InstallationHealthUtil.formatTime(at(-10 * MINUTE).toISOString())} and came back empty. The queues have a Valkey of their own, so no queued job was lost, but what OneUptime kept in this one was: push notifications whose delivery it had not checked yet, the locks that stop two servers doing the same work at once, counts such as wrong two-factor codes, and caches.`,
    );
    expect(main!.fix).toBe(INSTALLATION_HEALTH_VALKEY_RESTARTED.cacheFix);
    expect(main!.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.redis);
    expect(main!.guidePath).toBe(ONEUPTIME_HEALTH_GUIDES.valkeyRestarted);

    // The queue Valkey: the jobs queued in it, as with one Valkey.
    expect(queue!.words).toBe(
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ValkeyRestarted]
        .words,
    );
    expect(queue!.sentence).toBe(
      `Queue Valkey restarted at ${InstallationHealthUtil.formatTime(at(-2 * HOUR).toISOString())} and came back empty, so the jobs queued in it then were lost, such as notifications not yet sent, workflow runs and retries. Scheduled jobs came back by themselves.`,
    );
    expect(queue!.guidePath).toBe(ONEUPTIME_HEALTH_GUIDES.valkeyRestarted);
  });

  test("the main Valkey's restart, with the queues on their own, gives no append-only advice: it kept no queued job", () => {
    const findings: Array<InstallationHealthFinding> = restartFindings({
      isQueueValkeySeparate: true,
      valkeyHealth: valkey({ uptimeInSeconds: 600 }),
      // The queue Valkey has run for days.
      queueValkeyHealth: valkey({ uptimeInSeconds: 9 * 24 * 60 * 60 }),
      receivingHistory: history(),
    });

    expect(findings).toHaveLength(1);
    expect(findings[0]!.id).toBe(InstallationHealthFindingId.ValkeyRestarted);
    expect(findings[0]!.fixSentence).toBe(
      "Nothing queued was lost, and OneUptime makes its locks, counts and caches again as it goes. If no one restarted it, find why it did in its log and in its container's or pod's events, such as running out of memory.",
    );

    for (const installKind of [
      ServerInstallKind.DockerCompose,
      ServerInstallKind.Kubernetes,
      undefined,
    ]) {
      const [finding] = restartFindings({
        isQueueValkeySeparate: true,
        valkeyHealth: valkey({ uptimeInSeconds: 600 }),
        receivingHistory: history(),
        installKind: installKind,
      });

      expect(finding!.fixSentence).not.toMatch(
        /append-only|VALKEY_APPEND_ONLY|persistence|appendonly/,
      );
      expect(finding!.sentence).not.toContain("the jobs queued in it");
    }
  });

  test("the main Valkey with an append-only file kept what it held, whatever the queue Valkey lost", () => {
    const [finding] = restartFindings({
      isQueueValkeySeparate: true,
      valkeyHealth: valkey({ uptimeInSeconds: 600, isAofEnabled: true }),
      receivingHistory: history({ losses: [queueLost(-9 * MINUTE)] }),
    });

    expect(finding!.id).toBe(InstallationHealthFindingId.ValkeyRestarted);
    expect(finding!.words).toBe(INSTALLATION_HEALTH_VALKEY_RESTARTED.cacheKept);
    expect(finding!.sentence).toContain("so it kept what it held");
    expect(finding!.fix).toBe(INSTALLATION_HEALTH_VALKEY_RESTARTED.keptFix);
  });

  test("a queue Valkey of its own that came back empty: its own append-only file is the fix, never VALKEY_APPEND_ONLY or valkey.queue.enabled", () => {
    const queueFinding: (
      installKind: ServerInstallKind | undefined,
    ) => InstallationHealthFinding = (
      installKind: ServerInstallKind | undefined,
    ): InstallationHealthFinding => {
      return restartFindings({
        isQueueValkeySeparate: true,
        valkeyHealth: valkey({ uptimeInSeconds: 9 * 24 * 60 * 60 }),
        queueValkeyHealth: valkey({ uptimeInSeconds: 600 }),
        receivingHistory: history(),
        installKind: installKind,
      }).find((finding: InstallationHealthFinding): boolean => {
        return finding.id.endsWith("-queue");
      })!;
    };

    // Read as getInstallKindWords reads them: each install's own, where it has them.
    const queueFixOn: Readonly<Partial<Record<ServerInstallKind, string>>> =
      INSTALLATION_HEALTH_VALKEY_RESTARTED.queueFixOn;
    const compose: InstallationHealthFinding = queueFinding(
      ServerInstallKind.DockerCompose,
    );

    expect(compose.fixSentence).toBe(
      queueFixOn[ServerInstallKind.DockerCompose],
    );
    expect(compose.fixSentence).toContain("VALKEY_QUEUE_HOST");
    expect(compose.fixSentence).toContain("appendonly yes");
    expect(compose.fixSentence).not.toContain("VALKEY_APPEND_ONLY=yes");
    expect(compose.fixSentence).not.toMatch(/helm|valkey\.queue/);

    const kubernetes: InstallationHealthFinding = queueFinding(
      ServerInstallKind.Kubernetes,
    );

    expect(kubernetes.fixSentence).toBe(
      queueFixOn[ServerInstallKind.Kubernetes],
    );
    expect(kubernetes.fixSentence).toContain(
      "valkey.queue.master.persistence.enabled: true",
    );
    expect(kubernetes.fixSentence).not.toContain("valkey.queue.enabled");
    expect(kubernetes.fixSentence).not.toContain(
      "valkey.master.persistence.enabled",
    );
    expect(kubernetes.fixSentence).not.toMatch(/config\.env|npm /);

    // A server that cannot tell how it was installed names both.
    expect(queueFinding(undefined).fixSentence).toBe(
      INSTALLATION_HEALTH_VALKEY_RESTARTED.queueFix,
    );
  });

  test("a queue Valkey of its own that keeps an append-only file kept its queued jobs, or says the file is on now", () => {
    const kept: InstallationHealthFinding = restartFindings({
      isQueueValkeySeparate: true,
      queueValkeyHealth: valkey({ uptimeInSeconds: 600, isAofEnabled: true }),
      receivingHistory: history(),
    })[0]!;

    expect(kept.id).toBe(
      `${InstallationHealthFindingId.ValkeyRestarted}-queue`,
    );
    expect(kept.words).toBe(INSTALLATION_HEALTH_VALKEY_RESTARTED.kept);
    expect(kept.fix).toBe(INSTALLATION_HEALTH_VALKEY_RESTARTED.keptFix);

    // The queues lost what they held after it: the file did not keep them.
    const lost: InstallationHealthFinding = restartFindings({
      isQueueValkeySeparate: true,
      queueValkeyHealth: valkey({ uptimeInSeconds: 600, isAofEnabled: true }),
      receivingHistory: history({ losses: [queueLost(-9 * MINUTE)] }),
    })[0]!;

    expect(lost.words).toBe(
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ValkeyRestarted]
        .words,
    );
    expect(lost.fix).toBe(INSTALLATION_HEALTH_VALKEY_RESTARTED.withFileFix);
  });

  test("with one Valkey, a queue Valkey's reading is never told", () => {
    const findings: Array<InstallationHealthFinding> = restartFindings({
      valkeyHealth: valkey({ uptimeInSeconds: 600 }),
      queueValkeyHealth: valkey({ uptimeInSeconds: 600 }),
      receivingHistory: history(),
    });

    expect(
      findings.map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toEqual([InstallationHealthFindingId.ValkeyRestarted]);
    expect(findings[0]!.words).toBe(
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ValkeyRestarted]
        .words,
    );
  });

  test("nothing after a day, on a new install, or while the record cannot be read", () => {
    expect(
      restartFindings({
        valkeyHealth: valkey({ uptimeInSeconds: 2 * 24 * 60 * 60 }),
        receivingHistory: history(),
      }),
    ).toEqual([]);

    expect(
      restartFindings({
        valkeyHealth: valkey({ uptimeInSeconds: 10 * 60 }),
        receivingHistory: history({ recordSince: -8 * MINUTE }),
      }),
    ).toEqual([]);

    expect(
      restartFindings({
        valkeyHealth: valkey({ uptimeInSeconds: 10 * 60 }),
        receivingHistory: null,
      }),
    ).toEqual([]);

    // An older reader that says no uptime.
    expect(
      restartFindings({
        valkeyHealth: valkey({}),
        receivingHistory: history(),
      }),
    ).toEqual([]);
  });
});
