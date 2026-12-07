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

  test("with a queue Valkey of its own, it is that one's restart that is told", () => {
    const [finding, ...others] = restartFindings({
      isQueueValkeySeparate: true,
      // The cache Valkey restarting loses no queued job.
      valkeyHealth: valkey({ uptimeInSeconds: 600 }),
      queueValkeyHealth: valkey({ uptimeInSeconds: 2 * 60 * 60 }),
      receivingHistory: history(),
    });

    expect(others).toEqual([]);
    expect(finding!.id).toBe(
      `${InstallationHealthFindingId.ValkeyRestarted}-queue`,
    );
    expect(finding!.sentence).toMatch(/^Queue Valkey restarted at /);
    expect(finding!.guidePath).toBe(ONEUPTIME_HEALTH_GUIDES.valkeyRestarted);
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
