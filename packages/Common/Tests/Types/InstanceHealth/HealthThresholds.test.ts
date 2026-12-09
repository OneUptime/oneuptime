import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import InstallationHealthUtil, {
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  INSTALLATION_HEALTH_QUEUE_WAITED_WORDS,
  INSTALLATION_HEALTH_TELEMETRY_QUEUE_LOSING_WORDS,
  QueueWaitReading,
} from "../../../Types/InstallationHealth/QueueBacklog";
import { VALKEY_MEMORY_REFUSING_TELEMETRY_WORDS } from "../../../Types/InstallationHealth/TelemetryRefusals";
import InstanceCapacityUtil, {
  INSTANCE_CAPACITY_QUEUES,
  InstanceCapacityResult,
  InstanceCapacityState,
  InstanceCapacityValkey,
} from "../../../Types/InstanceCapacity/InstanceCapacity";
import {
  POSTGRES_CONNECTIONS_FIX_PERCENT,
  POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT,
  QUEUE_WAIT_FIX_AFTER_MS,
  QUEUE_WAIT_LIMITS,
  TELEMETRY_BODY_LIFETIME_SECONDS,
  VALKEY_MEMORY_FIX_PERCENT,
  VALKEY_MEMORY_NEAR_LIMIT_PERCENT,
  isValkeyMemoryAtFixLine,
  isValkeyMemoryShareAtFixLine,
  isValkeyRefusingTelemetry,
  readTelemetryBodyLifetimeSeconds,
} from "../../../Types/InstanceHealth/HealthThresholds";
import ServerAlertsUtil, {
  ServerAlertPostgresConnectionsSignal,
  ServerAlertValkeySignal,
} from "../../../Types/ServerSending/ServerAlerts";
import { TelemetryIngestRefusals } from "../../../Types/Telemetry/TelemetryIngestRefusals";
import { CRITICAL_WORKER_QUEUES } from "../../../Types/Queue/WorkerQueues";

/*
 * ONE RULE FOR VALKEY'S MEMORY, THE BACKGROUND JOBS AND POSTGRESQL'S
 * CONNECTIONS (#12768).
 *
 * OneUptime Health judged each of these three in three rulebooks, each
 * with numbers of its own: its findings (the Health landing card, npm run
 * doctor, diagnose.sh), Health > Capacity and its email, and the Master
 * Admin Alerts. The card warned of Valkey at 80% while Capacity's email
 * said near the limit from 70% and ingest refused telemetry at 85%, and
 * PostgreSQL was worth a look at 75% on the card and at 80% on Capacity.
 * Now each reads its lines from HealthThresholds, and these tests hold
 * them to it: a rulebook that keeps a number of its own fails the first,
 * and one that judges another way fails the rest.
 */

const MB: number = 1024 * 1024;
const MINUTE: number = 60 * 1000;

const TYPES: string = path.resolve(__dirname, "../../../Types");

// The three rulebooks, and what they read the queues' limits through.
const RULEBOOKS: ReadonlyArray<string> = [
  "InstallationHealth/InstallationHealth.ts",
  "InstanceCapacity/InstanceCapacity.ts",
  "ServerSending/ServerAlerts.ts",
];

const RULEBOOK_HELPERS: ReadonlyArray<string> = [
  "InstanceCapacity/QueueWait.ts",
  "InstallationHealth/QueueBacklog.ts",
  "InstallationHealth/ValkeyFindings.ts",
];

/*
 * A constant of a rulebook about one of the three, by its name. Not one
 * of them: QUEUE_WAIT_WORTH_SAYING_MS, from when the Capacity page says how
 * long a job waited (a minute), which is words, not a line it judges by.
 */
const THRESHOLD_NAME: RegExp =
  /\bconst\s+((?:VALKEY_MEMORY|POSTGRES_CONNECTIONS|QUEUE_WAIT|QUEUE_BACKLOG)_[A-Z0-9_]*)\s*(?::[^=]+)?=\s*([^;]+);/g;
const NOT_THRESHOLDS: ReadonlyArray<string> = ["QUEUE_WAIT_WORTH_SAYING_MS"];
const HAS_A_NUMBER: RegExp = /\b\d/;

const REFUSALS: TelemetryIngestRefusals = {
  valkeyMemoryLimitPercent: 85,
  projectQueueLimit: 10_000,
  isRead: true,
  refusingAll: null,
  projects: [],
};

function facts(
  overrides: Partial<InstallationHealthFacts>,
): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    version: {
      current: "18.4.0",
      latest: null,
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    ...overrides,
  };
}

// What each says: nothing, near the limit (worth a look), or something to fix.
type Verdict = "none" | "near" | "fix";

function verdictOfFinding(
  finding: InstallationHealthFinding | undefined,
): Verdict {
  if (!finding) {
    return "none";
  }

  return finding.level === InstallationHealthLevel.Fix ? "fix" : "near";
}

function verdictOfCapacity(result: InstanceCapacityResult): Verdict {
  if (result.state !== InstanceCapacityState.NearLimit) {
    return "none";
  }

  return InstanceCapacityUtil.isCritical(result) ? "fix" : "near";
}

// The alert says nothing new between the lines: what was last told stands.
const ALERT_OF: Record<Verdict, string> = {
  none: "working",
  near: "stands",
  fix: "failing",
};

function alertOf(
  signal: ServerAlertValkeySignal | ServerAlertPostgresConnectionsSignal | null,
): string {
  if (!signal) {
    return "stands";
  }

  return signal.isFailing ? "failing" : "working";
}

// One Valkey for everything, as a stock install runs it, refusing telemetry at 85%.
function valkeyFinding(percent: number): InstallationHealthFinding | undefined {
  return InstallationHealthUtil.valkeyHealthFindings(
    facts({
      telemetryIngestRefusals: REFUSALS,
      valkeyHealth: {
        usedMemoryInBytes: percent * MB,
        maxMemoryInBytes: 100 * MB,
        maxMemoryPolicy: "noeviction",
        evictedKeys: 0,
      },
    }),
  ).find((finding: InstallationHealthFinding): boolean => {
    return finding.id === InstallationHealthFindingId.ValkeyMemory;
  });
}

function valkeyCapacity(percent: number): InstanceCapacityResult {
  return InstanceCapacityUtil.evaluateValkey({
    readings: [
      {
        instance: InstanceCapacityValkey.Valkey,
        usedBytes: percent * MB,
        maxBytes: 100 * MB,
      },
    ],
    refusePercent: 85,
    wasNearLimit: false,
  });
}

function valkeyAlert(percent: number): ServerAlertValkeySignal | null {
  return ServerAlertsUtil.evaluateValkeyPressure({
    primary: {
      usedMemoryInBytes: percent * MB,
      maxMemoryInBytes: 100 * MB,
      maxMemoryPolicy: "noeviction",
      evictedKeys: 0,
    },
    telemetryRefusePercent: 85,
  });
}

function postgresFinding(inUse: number): InstallationHealthFinding | undefined {
  return InstallationHealthUtil.postgresHealthFindings(
    facts({
      postgresHealth: { totalConnections: inUse, maxConnections: 100 },
    }),
  ).find((finding: InstallationHealthFinding): boolean => {
    return finding.id === InstallationHealthFindingId.PostgresConnections;
  });
}

function postgresCapacity(inUse: number): InstanceCapacityResult {
  return InstanceCapacityUtil.evaluatePostgres({
    reading: { inUse: inUse, max: 100 },
    wasNearLimit: false,
  });
}

function queueFindings(
  waits: Array<QueueWaitReading>,
  overrides: Partial<InstallationHealthFacts> = {},
): Array<InstallationHealthFinding> {
  return InstallationHealthUtil.queueFindings(
    facts({ queueWaits: waits, ...overrides }),
  );
}

function queueCapacity(waits: Array<QueueWaitReading>): InstanceCapacityResult {
  return InstanceCapacityUtil.evaluateQueues({
    readings: waits,
    isTelemetryWriterShedding: false,
    wasNearLimit: false,
  });
}

describe("one module holds the lines", () => {
  test("Valkey: near its limit from 70%, something to fix from 85%, where ingest refuses telemetry", () => {
    expect(VALKEY_MEMORY_NEAR_LIMIT_PERCENT).toBe(70);
    expect(VALKEY_MEMORY_FIX_PERCENT).toBe(85);
  });

  test("PostgreSQL's connections: near its limit from 80%, something to fix from 90%", () => {
    expect(POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT).toBe(80);
    expect(POSTGRES_CONNECTIONS_FIX_PERCENT).toBe(90);
  });

  test("a queue whose oldest job waited an hour is something to fix", () => {
    expect(QUEUE_WAIT_FIX_AFTER_MS).toBe(60 * MINUTE);
  });

  test.each(RULEBOOKS)(
    "%s reads its lines from HealthThresholds",
    (file: string) => {
      expect(fs.readFileSync(path.join(TYPES, file), "utf8")).toContain(
        '} from "../InstanceHealth/HealthThresholds";',
      );
    },
  );

  test.each([...RULEBOOKS, ...RULEBOOK_HELPERS])(
    "%s keeps no number of its own for Valkey's memory, the queues or PostgreSQL's connections",
    (file: string) => {
      const source: string = fs.readFileSync(path.join(TYPES, file), "utf8");
      const ownNumbers: Array<string> = [];

      for (const match of source.matchAll(THRESHOLD_NAME)) {
        const name: string = match[1]!;
        const value: string = match[2]!;

        if (!NOT_THRESHOLDS.includes(name) && HAS_A_NUMBER.test(value)) {
          ownNumbers.push(`${name} = ${value.trim()}`);
        }
      }

      expect(ownNumbers).toEqual([]);
    },
  );
});

describe("Valkey's memory: the card, Capacity and its email, and the alerts agree", () => {
  test("at 75% of maxmemory, the card, the Capacity page and the email all say near the limit", () => {
    const finding: InstallationHealthFinding | undefined = valkeyFinding(75);

    expect(finding?.level).toBe(InstallationHealthLevel.Warn);

    const capacity: InstanceCapacityResult = valkeyCapacity(75);

    expect(capacity.state).toBe(InstanceCapacityState.NearLimit);
    expect(InstanceCapacityUtil.isCritical(capacity)).toBe(false);
    // The alert waits for the fix line.
    expect(valkeyAlert(75)).toBe(null);
  });

  test("at 86%, the card shows a fix that names the telemetry refusal", () => {
    const finding: InstallationHealthFinding = valkeyFinding(86)!;

    expect(finding.level).toBe(InstallationHealthLevel.Fix);
    expect(finding.words).toBe(VALKEY_MEMORY_REFUSING_TELEMETRY_WORDS);
    expect(finding.sentence).toContain("OneUptime refuses telemetry from 85%");
    expect(InstanceCapacityUtil.isCritical(valkeyCapacity(86))).toBe(true);
    expect(valkeyAlert(86)).toMatchObject({ isFailing: true });
  });

  test.each([
    0, 30, 59, 60, 69, 69.9, 70, 75, 80, 84, 84.9, 85, 86, 90, 99, 100,
  ])("at %p%% all three say the same", (percent: number) => {
    const said: Verdict = verdictOfFinding(valkeyFinding(percent));

    expect(said).toBe(
      percent >= VALKEY_MEMORY_FIX_PERCENT
        ? "fix"
        : percent >= VALKEY_MEMORY_NEAR_LIMIT_PERCENT
          ? "near"
          : "none",
    );
    expect(verdictOfCapacity(valkeyCapacity(percent))).toBe(said);
    expect(alertOf(valkeyAlert(percent))).toBe(ALERT_OF[said]);
  });

  test("refusing telemetry from lower down, all three call that line the fix", () => {
    const refusing: TelemetryIngestRefusals = {
      ...REFUSALS,
      valkeyMemoryLimitPercent: 75,
    };
    const finding: InstallationHealthFinding | undefined =
      InstallationHealthUtil.valkeyHealthFindings(
        facts({
          telemetryIngestRefusals: refusing,
          valkeyHealth: {
            usedMemoryInBytes: 76 * MB,
            maxMemoryInBytes: 100 * MB,
          },
        }),
      ).find((each: InstallationHealthFinding): boolean => {
        return each.id === InstallationHealthFindingId.ValkeyMemory;
      });

    expect(finding?.level).toBe(InstallationHealthLevel.Fix);
    expect(
      InstanceCapacityUtil.isCritical(
        InstanceCapacityUtil.evaluateValkey({
          readings: [
            {
              instance: InstanceCapacityValkey.Valkey,
              usedBytes: 76 * MB,
              maxBytes: 100 * MB,
            },
          ],
          refusePercent: 75,
          wasNearLimit: false,
        }),
      ),
    ).toBe(true);
    expect(
      ServerAlertsUtil.evaluateValkeyPressure({
        primary: { usedMemoryInBytes: 76 * MB, maxMemoryInBytes: 100 * MB },
        telemetryRefusePercent: 75,
      }),
    ).toMatchObject({ isFailing: true });
  });

  test("a Valkey with no maxmemory is near its limit on the card and on Capacity, and never critical", () => {
    const finding: InstallationHealthFinding | undefined =
      InstallationHealthUtil.valkeyHealthFindings(
        facts({
          valkeyHealth: { usedMemoryInBytes: 300 * MB, maxMemoryInBytes: 0 },
        }),
      )[0];
    const capacity: InstanceCapacityResult =
      InstanceCapacityUtil.evaluateValkey({
        readings: [
          {
            instance: InstanceCapacityValkey.Valkey,
            usedBytes: 300 * MB,
            maxBytes: 0,
          },
        ],
        refusePercent: 85,
        wasNearLimit: false,
      });

    expect(verdictOfFinding(finding)).toBe("near");
    expect(verdictOfCapacity(capacity)).toBe("near");
  });

  test("the fix line, of bytes and of a share", () => {
    expect(isValkeyMemoryAtFixLine({ usedBytes: 85, maxBytes: 100 })).toBe(
      true,
    );
    expect(isValkeyMemoryAtFixLine({ usedBytes: 84, maxBytes: 100 })).toBe(
      false,
    );
    expect(
      isValkeyMemoryAtFixLine({
        usedBytes: 61,
        maxBytes: 100,
        telemetryRefusePercent: 60,
      }),
    ).toBe(true);
    // No maxmemory: no share to speak of.
    expect(isValkeyMemoryAtFixLine({ usedBytes: 85, maxBytes: 0 })).toBe(false);
    expect(isValkeyMemoryAtFixLine({ usedBytes: null, maxBytes: 100 })).toBe(
      false,
    );
    expect(
      isValkeyRefusingTelemetry({
        usedBytes: 99,
        maxBytes: 100,
        telemetryRefusePercent: 0,
      }),
    ).toBe(false);
    expect(isValkeyMemoryShareAtFixLine({ percent: 85 })).toBe(true);
    expect(isValkeyMemoryShareAtFixLine({ percent: 84.9 })).toBe(false);
    expect(
      isValkeyMemoryShareAtFixLine({ percent: 61, telemetryRefusePercent: 60 }),
    ).toBe(true);
    expect(isValkeyMemoryShareAtFixLine({ percent: null })).toBe(false);
  });
});

describe("PostgreSQL's connections: the card, Capacity and its email, and the alerts agree", () => {
  test.each([0, 50, 69, 70, 75, 79, 80, 85, 89, 90, 95, 100])(
    "%d of 100 in use: all three say the same",
    (inUse: number) => {
      const said: Verdict = verdictOfFinding(postgresFinding(inUse));

      expect(said).toBe(
        inUse >= POSTGRES_CONNECTIONS_FIX_PERCENT
          ? "fix"
          : inUse >= POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT
            ? "near"
            : "none",
      );
      expect(verdictOfCapacity(postgresCapacity(inUse))).toBe(said);
      expect(
        alertOf(
          ServerAlertsUtil.evaluatePostgresConnections({
            activeConnections: inUse,
            maxConnections: 100,
          }),
        ),
      ).toBe(ALERT_OF[said]);
    },
  );

  test("the card links to Capacity, which shows it on every edition", () => {
    expect(postgresFinding(85)?.adminPath).toBe("/admin/health/capacity");
    expect(valkeyFinding(75)?.adminPath).toBe("/admin/health/capacity");
  });
});

describe("the background jobs: the card and Capacity's email agree", () => {
  /*
   * #13072: the critical workers take these queues because they must not
   * wait (CRITICAL_WORKER_QUEUES): incidents open from them, and pages go
   * out. Each has a limit of its own, as tight as paging's - never bulk
   * telemetry's ten minutes - and Capacity reads it, so its email covers it.
   */
  test.each([...CRITICAL_WORKER_QUEUES])(
    "%s, a queue the critical workers take, has a limit of its own, as tight as paging's, and Capacity reads it",
    (queue: string) => {
      expect(Object.keys(QUEUE_WAIT_LIMITS)).toContain(queue);
      expect(QUEUE_WAIT_LIMITS[queue]).toEqual(
        QUEUE_WAIT_LIMITS["WorkerCritical"],
      );
      expect(INSTANCE_CAPACITY_QUEUES).toContain(queue);

      // Its oldest job 3 minutes old: the card says so, and Capacity is near its limit.
      const waits: Array<QueueWaitReading> = [
        { queue: queue, oldestWaitingMs: 3 * MINUTE },
      ];

      expect(queueFindings(waits)).toHaveLength(1);
      expect(queueCapacity(waits).state).toBe(InstanceCapacityState.NearLimit);
    },
  );

  test.each(
    INSTANCE_CAPACITY_QUEUES.flatMap((queue: string) => {
      return [0, 1, 2, 5, 10, 30, 59, 60, 61, 70, 120].map(
        (minutes: number): [string, number] => {
          return [queue, minutes];
        },
      );
    }),
  )("%s, its oldest job %i minutes old", (queue: string, minutes: number) => {
    const waits: Array<QueueWaitReading> = [
      { queue: queue, oldestWaitingMs: minutes * MINUTE },
    ];

    expect(verdictOfCapacity(queueCapacity(waits))).toBe(
      verdictOfFinding(queueFindings(waits)[0]),
    );
  });

  test.each([null, 5, 900, 15_000_000])(
    "a Telemetry queue whose oldest job waited 70 minutes is a fix on the card, with %p waiting",
    (waiting: number | null) => {
      const findings: Array<InstallationHealthFinding> = queueFindings(
        [{ queue: "Telemetry", oldestWaitingMs: 70 * MINUTE }],
        {
          queues:
            waiting === null ? [] : [{ name: "Telemetry", waiting: waiting }],
        },
      );

      expect(findings).toHaveLength(1);
      expect(findings[0]!.level).toBe(InstallationHealthLevel.Fix);
    },
  );

  test("Capacity names a queue whose oldest job waited an hour before one further past its own limit", () => {
    const result: InstanceCapacityResult = queueCapacity([
      // 7.5 times its two minutes...
      { queue: "WorkerCritical", oldestWaitingMs: 15 * MINUTE },
      // ...and 7 times its ten, but past the hour.
      { queue: "Telemetry", oldestWaitingMs: 70 * MINUTE },
    ]);

    expect(result.queue).toEqual({
      queue: "Telemetry",
      oldestWaitingMs: 70 * MINUTE,
    });
    expect(InstanceCapacityUtil.isCritical(result)).toBe(true);
  });

  test("the card links the Community Edition to Capacity, which has the queues' waits", () => {
    const findings: Array<InstallationHealthFinding> = queueFindings(
      [{ queue: "Worker", oldestWaitingMs: 20 * MINUTE }],
      { isEnterpriseEdition: false },
    );

    expect(findings[0]!.adminPath).toBe("/admin/health/capacity");
    expect(
      queueFindings([{ queue: "Worker", oldestWaitingMs: 20 * MINUTE }], {
        isEnterpriseEdition: true,
      })[0]!.adminPath,
    ).toBe("/admin/health/queues");
  });
});

describe("a Telemetry batch that waited longer than its body lives is lost", () => {
  test("six hours unless TELEMETRY_BODY_TTL_SECONDS says otherwise", () => {
    expect(TELEMETRY_BODY_LIFETIME_SECONDS).toBe(6 * 60 * 60);
    expect(readTelemetryBodyLifetimeSeconds({})).toBe(6 * 60 * 60);
    expect(
      readTelemetryBodyLifetimeSeconds({ TELEMETRY_BODY_TTL_SECONDS: "86400" }),
    ).toBe(86400);
    expect(
      readTelemetryBodyLifetimeSeconds({ TELEMETRY_BODY_TTL_SECONDS: " 900 " }),
    ).toBe(900);

    for (const value of ["0", "-60", "a while", "30s", "1.5", ""]) {
      expect(
        readTelemetryBodyLifetimeSeconds({ TELEMETRY_BODY_TTL_SECONDS: value }),
      ).toBe(TELEMETRY_BODY_LIFETIME_SECONDS);
    }
  });

  test("past it, the Telemetry queue's finding says telemetry is being lost, not only that the workers are behind", () => {
    const losing: InstallationHealthFinding = queueFindings(
      [{ queue: "Telemetry", oldestWaitingMs: 7 * 60 * MINUTE }],
      { queues: [{ name: "Telemetry", waiting: 15_000_000 }] },
    )[0]!;

    expect(losing.level).toBe(InstallationHealthLevel.Fix);
    expect(losing.words).toBe(
      INSTALLATION_HEALTH_TELEMETRY_QUEUE_LOSING_WORDS.withCount,
    );
    expect(losing.sentence).toBe(
      "The oldest batch in the Telemetry queue has waited 7 hours (15000000 waiting), longer than OneUptime keeps a batch (6 hours): telemetry that waits that long is lost before it is stored.",
    );

    // Not yet: the workers are behind.
    expect(
      queueFindings([
        { queue: "Telemetry", oldestWaitingMs: 5 * 60 * MINUTE },
      ])[0]!.words,
    ).toBe(INSTALLATION_HEALTH_QUEUE_WAITED_WORDS.withoutCount);

    // Another queue never loses its jobs this way.
    expect(
      queueFindings([{ queue: "Worker", oldestWaitingMs: 7 * 60 * MINUTE }])[0]!
        .words,
    ).toBe(INSTALLATION_HEALTH_QUEUE_WAITED_WORDS.withoutCount);
  });

  test("an install that keeps bodies for less is told from its own lifetime, even before the queue's limit", () => {
    const losing: InstallationHealthFinding = queueFindings(
      [{ queue: "Telemetry", oldestWaitingMs: 6 * MINUTE }],
      { telemetryBodyLifetimeSeconds: 5 * 60 },
    )[0]!;

    expect(losing.level).toBe(InstallationHealthLevel.Fix);
    expect(losing.sentence).toBe(
      "The oldest batch in the Telemetry queue has waited 6 minutes, longer than OneUptime keeps a batch (5 minutes): telemetry that waits that long is lost before it is stored.",
    );
  });
});
