import { describe, expect, test } from "@jest/globals";
import InstanceCapacityUtil, {
  CLICKHOUSE_DISK_CRITICAL_PERCENT,
  CLICKHOUSE_DISK_HEALTHY_GAP_PERCENT,
  CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT,
  INSTANCE_CAPACITY_CHECKS,
  INSTANCE_CAPACITY_LIMITS,
  INSTANCE_CAPACITY_MEASURES,
  INSTANCE_CAPACITY_QUEUES,
  INSTANCE_CAPACITY_SETTINGS,
  INSTANCE_CAPACITY_STATES,
  INSTANCE_CAPACITY_TELEMETRY_QUEUE,
  INSTANCE_CAPACITY_TITLES,
  INSTANCE_CAPACITY_WORKERS_SETTINGS_FOR_BOTH,
  InstanceCapacityAnswer,
  InstanceCapacityCheck,
  InstanceCapacityClickhouseDiskReading,
  InstanceCapacityFacts,
  InstanceCapacityProbeReading,
  InstanceCapacityResult,
  InstanceCapacitySetting,
  InstanceCapacitySettingSentence,
  InstanceCapacityState,
  InstanceCapacityValkey,
  InstanceCapacityWords,
  POSTGRES_CONNECTIONS_HEALTHY_BELOW_PERCENT,
  POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT,
  POSTGRES_DISK_CRITICAL_PERCENT,
  POSTGRES_DISK_HEALTHY_BELOW_PERCENT,
  POSTGRES_DISK_NEAR_LIMIT_PERCENT,
  PROBE_BACKLOG_HEALTHY_BELOW_PERCENT,
  PROBE_BACKLOG_NEAR_LIMIT_MIN_LATE_MONITORS,
  PROBE_BACKLOG_NEAR_LIMIT_PERCENT,
  QUEUE_BACKLOG_HEALTHY_BELOW_MS,
  QUEUE_BACKLOG_NEAR_LIMIT_MS,
  VALKEY_MEMORY_HEALTHY_BELOW_PERCENT,
  VALKEY_MEMORY_NEAR_LIMIT_PERCENT,
} from "../../../Types/InstanceCapacity/InstanceCapacity";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { PostgresVolumeSource } from "../../../Types/InstallationHealth/PostgresDisk";
import { InstanceCapacityPgBouncerReading } from "../../../Types/InstanceCapacity/PgBouncerPools";
import { QueueJobsRunBy } from "../../../Types/InstanceCapacity/QueueWait";
import {
  createTranslator,
  getTemplatePlaceholders,
  Translator,
} from "../../../Types/Translator";
import { TRANSLATED_LANGUAGES } from "../../../Scripts/I18n/ServerLocales";
import { getServerTranslator } from "../../../Server/Utils/ServerTranslation";
import { readAdminDashboardLocale } from "../../Helpers/AdminDashboardLocales";

/*
 * WHAT THIS SERVER IS ABOUT TO RUN OUT OF (Types/InstanceCapacity).
 *
 * Each check is near its limit from one line and healthy again only below a
 * lower one (hysteresis), names the setting that gives it more room, and
 * says Unknown - never a false alarm, never all-clear - when it could not
 * read its datastore. The words are the page's and the email's: here in
 * English, and in German and Persian as the Admin Dashboard draws them.
 */

const MINUTE: number = 60 * 1000;
const GB: number = 1000 * 1000 * 1000;
const GI: number = 1024 * 1024 * 1024;

// The Admin Dashboard's own words, as a page's translator reads them.
const adminTranslator: (language: string) => Translator = (
  language: string,
): Translator => {
  const words: Record<string, unknown> = readAdminDashboardLocale(
    language,
  ) as Record<string, unknown>;

  return createTranslator(
    (text: string): string | undefined => {
      const value: unknown = words[text];

      return typeof value === "string" ? value : undefined;
    },
    language,
    { drawsOnPage: true },
  );
};

const ENGLISH: Translator = createTranslator(undefined, "en");

const facts: (
  overrides?: Partial<InstanceCapacityFacts>,
) => InstanceCapacityFacts = (
  overrides: Partial<InstanceCapacityFacts> = {},
): InstanceCapacityFacts => {
  return {
    valkey: [
      {
        instance: InstanceCapacityValkey.Valkey,
        usedBytes: GB,
        maxBytes: 4 * GB,
      },
    ],
    queues: INSTANCE_CAPACITY_QUEUES.map((queue: string) => {
      return { queue, oldestWaitingMs: 0 };
    }),
    postgres: { inUse: 20, max: 100 },
    // The chart's own PostgreSQL, its 25Gi volume half used (#12766).
    postgresDisk: {
      totalBytes: 25 * GI,
      usedBytes: 12.5 * GI,
      source: PostgresVolumeSource.Chart,
    },
    clickhouseDisks: [
      {
        host: "clickhouse-0",
        diskName: "default",
        usedBytes: 40 * GB,
        totalBytes: 100 * GB,
      },
    ],
    probes: [
      { probeId: "probe-1", probeName: "Probe EU", monitors: 100, late: 0 },
    ],
    hasGlobalProbes: true,
    isTelemetryWriterShedding: false,
    valkeyRefusePercent: 85,
    ...overrides,
  };
};

// ClickHouse's disks, each "<host>/<disk>" at its share used of 100 GB.
const clickhouseDisksAt: (
  percents: Record<string, number>,
) => Array<InstanceCapacityClickhouseDiskReading> = (
  percents: Record<string, number>,
): Array<InstanceCapacityClickhouseDiskReading> => {
  return Object.entries(percents).map(
    ([name, percent]: [
      string,
      number,
    ]): InstanceCapacityClickhouseDiskReading => {
      const [host, diskName]: Array<string> = name.split("/");

      return {
        host: host!,
        diskName: diskName || "default",
        usedBytes: percent * GB,
        totalBytes: 100 * GB,
      };
    },
  );
};

const clickhouseDiskAt: (
  percent: number,
  wasNearLimit: boolean,
  nearLimitPercent?: number,
) => InstanceCapacityResult = (
  percent: number,
  wasNearLimit: boolean,
  nearLimitPercent?: number,
): InstanceCapacityResult => {
  return InstanceCapacityUtil.evaluateClickhouseDisk({
    readings: clickhouseDisksAt({ "clickhouse-0/default": percent }),
    settings:
      nearLimitPercent === undefined
        ? undefined
        : { isNotificationOn: true, nearLimitPercent },
    wasNearLimit,
  });
};

const valkeyAt: (
  percent: number,
  wasNearLimit: boolean,
) => InstanceCapacityResult = (
  percent: number,
  wasNearLimit: boolean,
): InstanceCapacityResult => {
  return InstanceCapacityUtil.evaluateValkey({
    readings: [
      {
        instance: InstanceCapacityValkey.Valkey,
        usedBytes: percent * 10,
        maxBytes: 1000,
      },
    ],
    refusePercent: 85,
    wasNearLimit,
  });
};

const queueWaiting: (
  ms: number | null,
  wasNearLimit: boolean,
  extra?: Array<{ queue: string; oldestWaitingMs: number | null }>,
) => InstanceCapacityResult = (
  ms: number | null,
  wasNearLimit: boolean,
  extra: Array<{ queue: string; oldestWaitingMs: number | null }> = [],
): InstanceCapacityResult => {
  return InstanceCapacityUtil.evaluateQueues({
    readings: [{ queue: "Worker", oldestWaitingMs: ms }, ...extra],
    isTelemetryWriterShedding: false,
    wasNearLimit,
  });
};

const postgresAt: (
  inUse: number,
  wasNearLimit: boolean,
) => InstanceCapacityResult = (
  inUse: number,
  wasNearLimit: boolean,
): InstanceCapacityResult => {
  return InstanceCapacityUtil.evaluatePostgres({
    reading: { inUse, max: 100 },
    wasNearLimit,
  });
};

const probes: (
  readings: Array<InstanceCapacityProbeReading> | null,
  wasNearLimit: boolean,
  hasGlobalProbes?: boolean | null,
) => InstanceCapacityResult = (
  readings: Array<InstanceCapacityProbeReading> | null,
  wasNearLimit: boolean,
  hasGlobalProbes: boolean | null = true,
): InstanceCapacityResult => {
  return InstanceCapacityUtil.evaluateProbes({
    readings,
    hasGlobalProbes,
    wasNearLimit,
  });
};

const probe: (
  late: number,
  monitors: number,
  name?: string,
) => InstanceCapacityProbeReading = (
  late: number,
  monitors: number,
  name: string = "Probe EU",
): InstanceCapacityProbeReading => {
  return { probeId: `id-${name}`, probeName: name, monitors, late };
};

describe("the checks", () => {
  test("are the six limits, in the page's order, each with its own setting", () => {
    const results: Array<InstanceCapacityResult> =
      InstanceCapacityUtil.evaluate({ facts: facts() });

    expect(
      results.map((result: InstanceCapacityResult) => {
        return [result.check, result.state, result.setting];
      }),
    ).toEqual([
      [
        InstanceCapacityCheck.ValkeyMemory,
        InstanceCapacityState.Healthy,
        InstanceCapacitySetting.ValkeyMemory,
      ],
      [
        InstanceCapacityCheck.QueueBacklog,
        InstanceCapacityState.Healthy,
        InstanceCapacitySetting.Workers,
      ],
      [
        InstanceCapacityCheck.PostgresConnections,
        InstanceCapacityState.Healthy,
        InstanceCapacitySetting.PgBouncer,
      ],
      [
        InstanceCapacityCheck.PostgresDisk,
        InstanceCapacityState.Healthy,
        InstanceCapacitySetting.PostgresDiskChart,
      ],
      [
        InstanceCapacityCheck.ClickhouseDisk,
        InstanceCapacityState.Healthy,
        InstanceCapacitySetting.ClickhouseDisk,
      ],
      [
        InstanceCapacityCheck.ProbeBacklog,
        InstanceCapacityState.Healthy,
        InstanceCapacitySetting.ProbeCapacity,
      ],
    ]);
    expect(
      results.map((result: InstanceCapacityResult) => {
        return result.check;
      }),
    ).toEqual([...INSTANCE_CAPACITY_CHECKS]);
  });

  test("each reads its own history: one near its limit before keeps the others' lines", () => {
    const results: Array<InstanceCapacityResult> =
      InstanceCapacityUtil.evaluate({
        facts: facts({
          valkey: [
            {
              instance: InstanceCapacityValkey.Valkey,
              usedBytes: 65,
              maxBytes: 100,
            },
          ],
          postgres: { inUse: 75, max: 100 },
        }),
        nearLimitBefore: { [InstanceCapacityCheck.ValkeyMemory]: true },
      });

    // Valkey at 65% stays near (it was); PostgreSQL at 75% never got there.
    expect(results[0]!.state).toBe(InstanceCapacityState.NearLimit);
    expect(results[2]!.state).toBe(InstanceCapacityState.Healthy);
  });

  test("the thresholds are the ones the server promises", () => {
    expect([
      VALKEY_MEMORY_NEAR_LIMIT_PERCENT,
      VALKEY_MEMORY_HEALTHY_BELOW_PERCENT,
      QUEUE_BACKLOG_NEAR_LIMIT_MS,
      QUEUE_BACKLOG_HEALTHY_BELOW_MS,
      POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT,
      POSTGRES_CONNECTIONS_HEALTHY_BELOW_PERCENT,
      PROBE_BACKLOG_NEAR_LIMIT_PERCENT,
      PROBE_BACKLOG_NEAR_LIMIT_MIN_LATE_MONITORS,
      PROBE_BACKLOG_HEALTHY_BELOW_PERCENT,
    ]).toEqual([70, 60, 10 * MINUTE, 2 * MINUTE, 80, 70, 10, 10, 2]);
    expect([
      CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT,
      CLICKHOUSE_DISK_HEALTHY_GAP_PERCENT,
      CLICKHOUSE_DISK_CRITICAL_PERCENT,
    ]).toEqual([80, 5, 90]);
  });
});

describe("ClickHouse's disk", () => {
  test.each([
    [79, false, InstanceCapacityState.Healthy],
    [80, false, InstanceCapacityState.NearLimit],
    // A disk at 81% reads as near its limit (#12783).
    [81, false, InstanceCapacityState.NearLimit],
    [76, true, InstanceCapacityState.NearLimit],
    [75, true, InstanceCapacityState.NearLimit],
    [74.9, true, InstanceCapacityState.Healthy],
  ])(
    "%s% used (near before: %s) is %s",
    (percent: number, wasNearLimit: boolean, state: InstanceCapacityState) => {
      expect(clickhouseDiskAt(percent, wasNearLimit).state).toBe(state);
    },
  );

  test("the fullest disk of every shard and replica is the one judged", () => {
    const result: InstanceCapacityResult =
      InstanceCapacityUtil.evaluateClickhouseDisk({
        readings: clickhouseDisksAt({
          "chi-0-0/default": 40,
          "chi-0-1/default": 86,
          "chi-1-0/hot": 60,
        }),
        wasNearLimit: false,
      });

    expect(result.state).toBe(InstanceCapacityState.NearLimit);
    expect(result.clickhouseDisk).toEqual({
      host: "chi-0-1",
      diskName: "default",
      usedBytes: 86 * GB,
      totalBytes: 100 * GB,
      percent: 86,
    });
  });

  test("disks that could not be read, or none to read, are Unknown and never healthy", () => {
    for (const readings of [null, undefined, []]) {
      const result: InstanceCapacityResult =
        InstanceCapacityUtil.evaluateClickhouseDisk({
          readings,
          wasNearLimit: true,
        });

      expect(result.state).toBe(InstanceCapacityState.Unknown);
      expect(result.isNotApplicable).toBeUndefined();
    }

    // A reader that does not ask, as one from before ClickHouse's disk.
    const results: Array<InstanceCapacityResult> =
      InstanceCapacityUtil.evaluate({
        facts: facts({ clickhouseDisks: undefined }),
      });

    // After PostgreSQL's disk (#12766).
    expect(results[4]!.check).toBe(InstanceCapacityCheck.ClickhouseDisk);
    expect(results[4]!.state).toBe(InstanceCapacityState.Unknown);

    // A disk with no size, or an answer that is not one, is left out.
    expect(
      InstanceCapacityUtil.evaluateClickhouseDisk({
        readings: [
          { host: "a", diskName: "d", usedBytes: 10, totalBytes: 0 },
          { host: "b", diskName: "d", usedBytes: Number.NaN, totalBytes: 10 },
        ],
        wasNearLimit: false,
      }).state,
    ).toBe(InstanceCapacityState.Unknown);
  });

  test("the ClickHouse page's threshold moves its lines; a threshold no one could set is 80%", () => {
    expect(clickhouseDiskAt(70, false, 70).state).toBe(
      InstanceCapacityState.NearLimit,
    );
    expect(clickhouseDiskAt(66, true, 70).state).toBe(
      InstanceCapacityState.NearLimit,
    );
    expect(clickhouseDiskAt(64, true, 70).state).toBe(
      InstanceCapacityState.Healthy,
    );
    expect(clickhouseDiskAt(85, false, 90).state).toBe(
      InstanceCapacityState.Healthy,
    );

    for (const threshold of [0, 101, Number.NaN, -5]) {
      expect(clickhouseDiskAt(80, false, threshold).nearLimitPercent).toBe(80);
    }
  });

  test("is critical from 90%, or from the threshold when it is higher", () => {
    expect(InstanceCapacityUtil.isCritical(clickhouseDiskAt(89.9, true))).toBe(
      false,
    );
    expect(InstanceCapacityUtil.isCritical(clickhouseDiskAt(90, false))).toBe(
      true,
    );
    expect(
      InstanceCapacityUtil.isCritical(clickhouseDiskAt(93, false, 95)),
    ).toBe(false);
    expect(
      InstanceCapacityUtil.isCritical(clickhouseDiskAt(95, false, 95)),
    ).toBe(true);
    // Healthy is never critical, whatever the line.
    expect(InstanceCapacityUtil.isCritical(clickhouseDiskAt(50, false))).toBe(
      false,
    );
  });

  test("names the Helm value on Kubernetes, the server's disk on Docker Compose, and both when it cannot tell", () => {
    const settingOn: (
      installKind: ServerInstallKind | undefined,
    ) => InstanceCapacitySetting = (
      installKind: ServerInstallKind | undefined,
    ): InstanceCapacitySetting => {
      return InstanceCapacityUtil.evaluateClickhouseDisk({
        readings: clickhouseDisksAt({ "clickhouse-0/default": 85 }),
        installKind,
        wasNearLimit: false,
      }).setting;
    };

    expect(settingOn(ServerInstallKind.Kubernetes)).toBe(
      InstanceCapacitySetting.ClickhouseDiskKubernetes,
    );
    expect(settingOn(ServerInstallKind.DockerCompose)).toBe(
      InstanceCapacitySetting.ClickhouseDiskDockerCompose,
    );
    expect(settingOn(ServerInstallKind.Unknown)).toBe(
      InstanceCapacitySetting.ClickhouseDisk,
    );
    expect(settingOn(undefined)).toBe(InstanceCapacitySetting.ClickhouseDisk);
  });
});

describe("Valkey memory", () => {
  test.each([
    [0, false, InstanceCapacityState.Healthy],
    [69.9, false, InstanceCapacityState.Healthy],
    [70, false, InstanceCapacityState.NearLimit],
    [95, false, InstanceCapacityState.NearLimit],
    // Hysteresis: once near, it stays near until below 60%.
    [65, true, InstanceCapacityState.NearLimit],
    [60, true, InstanceCapacityState.NearLimit],
    [59.9, true, InstanceCapacityState.Healthy],
    // And a value between the lines is healthy while it was not near.
    [65, false, InstanceCapacityState.Healthy],
  ])(
    "%s%% (near before: %s) is %s",
    (percent: number, wasNearLimit: boolean, state: InstanceCapacityState) => {
      expect(valkeyAt(percent, wasNearLimit).state).toBe(state);
    },
  );

  test("a Valkey with no maxmemory is near its limit: it grows until its server runs out", () => {
    const result: InstanceCapacityResult = InstanceCapacityUtil.evaluateValkey({
      readings: [
        {
          instance: InstanceCapacityValkey.Valkey,
          usedBytes: 2 * GB,
          maxBytes: 0,
        },
      ],
      refusePercent: 85,
      wasNearLimit: false,
    });

    expect(result.state).toBe(InstanceCapacityState.NearLimit);
    expect(result.valkey).toEqual({
      instance: InstanceCapacityValkey.Valkey,
      usedBytes: 2 * GB,
      maxBytes: 0,
      percent: null,
    });
  });

  test("a Valkey that could not be read is Unknown, never healthy", () => {
    for (const readings of [
      [],
      [
        {
          instance: InstanceCapacityValkey.Valkey,
          usedBytes: null,
          maxBytes: null,
        },
      ],
    ]) {
      const result: InstanceCapacityResult =
        InstanceCapacityUtil.evaluateValkey({
          readings,
          refusePercent: 85,
          wasNearLimit: true,
        });

      expect(result.state).toBe(InstanceCapacityState.Unknown);
      expect(result.valkey).toBeUndefined();
    }
  });

  test("with the queues' Valkey apart, the one nearest its limit is named", () => {
    const result: InstanceCapacityResult = InstanceCapacityUtil.evaluateValkey({
      readings: [
        {
          instance: InstanceCapacityValkey.Valkey,
          usedBytes: 50,
          maxBytes: 100,
        },
        {
          instance: InstanceCapacityValkey.QueueValkey,
          usedBytes: 80,
          maxBytes: 100,
        },
      ],
      refusePercent: 85,
      wasNearLimit: false,
    });

    expect(result.state).toBe(InstanceCapacityState.NearLimit);
    expect(result.valkey?.instance).toBe(InstanceCapacityValkey.QueueValkey);
    expect(result.valkey?.percent).toBe(80);
  });

  test("one Valkey unread and the other fine is Unknown; one unread and the other near is near", () => {
    const unread: {
      instance: InstanceCapacityValkey;
      usedBytes: null;
      maxBytes: null;
    } = {
      instance: InstanceCapacityValkey.QueueValkey,
      usedBytes: null,
      maxBytes: null,
    };

    expect(
      InstanceCapacityUtil.evaluateValkey({
        readings: [
          {
            instance: InstanceCapacityValkey.Valkey,
            usedBytes: 10,
            maxBytes: 100,
          },
          unread,
        ],
        refusePercent: 85,
        wasNearLimit: false,
      }).state,
    ).toBe(InstanceCapacityState.Unknown);

    expect(
      InstanceCapacityUtil.evaluateValkey({
        readings: [
          {
            instance: InstanceCapacityValkey.Valkey,
            usedBytes: 90,
            maxBytes: 100,
          },
          unread,
        ],
        refusePercent: 85,
        wasNearLimit: false,
      }).state,
    ).toBe(InstanceCapacityState.NearLimit);
  });

  /*
   * Where OneUptime Health calls it something to fix (HealthThresholds,
   * #12768): from 85%, where ingest refuses telemetry, or from the refusal
   * when it is set lower. It used to be critical only once ingest refused,
   * so with shedding off a full Valkey never was.
   */
  test("is critical from 85%, or once ingest already refuses bulk telemetry", () => {
    expect(InstanceCapacityUtil.isCritical(valkeyAt(84.9, false))).toBe(false);
    expect(InstanceCapacityUtil.isCritical(valkeyAt(85, false))).toBe(true);
    // Shedding off: critical from 85% all the same.
    expect(
      InstanceCapacityUtil.isCritical({
        ...valkeyAt(95, false),
        refusePercent: 0,
      }),
    ).toBe(true);
    expect(
      InstanceCapacityUtil.isCritical({
        ...valkeyAt(84, false),
        refusePercent: 0,
      }),
    ).toBe(false);
    // Refusing from 75%: critical from there.
    expect(
      InstanceCapacityUtil.isCritical({
        ...valkeyAt(76, false),
        refusePercent: 75,
      }),
    ).toBe(true);
    // Never while healthy.
    expect(InstanceCapacityUtil.isCritical(valkeyAt(10, false))).toBe(false);
  });

  test("ingest refuses telemetry only on the queues' Valkey, and only with a maxmemory", () => {
    const cacheAt: (percent: number) => {
      instance: InstanceCapacityValkey;
      usedBytes: number;
      maxBytes: number;
    } = (
      percent: number,
    ): {
      instance: InstanceCapacityValkey;
      usedBytes: number;
      maxBytes: number;
    } => {
      return {
        instance: InstanceCapacityValkey.Valkey,
        usedBytes: percent,
        maxBytes: 100,
      };
    };

    // With the queues apart, the cache Valkey full is near, never refusing.
    const cacheNear: InstanceCapacityResult =
      InstanceCapacityUtil.evaluateValkey({
        readings: [
          cacheAt(95),
          {
            instance: InstanceCapacityValkey.QueueValkey,
            usedBytes: 10,
            maxBytes: 100,
          },
        ],
        refusePercent: 85,
        wasNearLimit: false,
      });

    expect(cacheNear.state).toBe(InstanceCapacityState.NearLimit);
    expect(cacheNear.valkey?.instance).toBe(InstanceCapacityValkey.Valkey);
    expect(cacheNear.refusePercent).toBe(0);
    // Critical from 85% all the same: a full cache fails writes (#12768).
    expect(InstanceCapacityUtil.isCritical(cacheNear)).toBe(true);

    // The queue Valkey already refusing is named before a fuller cache.
    const queueRefusing: InstanceCapacityResult =
      InstanceCapacityUtil.evaluateValkey({
        readings: [
          cacheAt(99),
          {
            instance: InstanceCapacityValkey.QueueValkey,
            usedBytes: 86,
            maxBytes: 100,
          },
        ],
        refusePercent: 85,
        wasNearLimit: false,
      });

    expect(queueRefusing.valkey?.instance).toBe(
      InstanceCapacityValkey.QueueValkey,
    );
    expect(queueRefusing.refusePercent).toBe(85);
    expect(InstanceCapacityUtil.isCritical(queueRefusing)).toBe(true);

    // One Valkey for everything: it is the one ingest measures.
    expect(valkeyAt(72, false).refusePercent).toBe(85);

    // A Valkey with no maxmemory has no share to refuse at.
    expect(
      InstanceCapacityUtil.evaluateValkey({
        readings: [
          {
            instance: InstanceCapacityValkey.Valkey,
            usedBytes: 2 * GB,
            maxBytes: 0,
          },
        ],
        refusePercent: 85,
        wasNearLimit: false,
      }).refusePercent,
    ).toBe(0);

    // Unread, the check still says where ingest refuses.
    expect(
      InstanceCapacityUtil.evaluateValkey({
        readings: [],
        refusePercent: 85,
        wasNearLimit: false,
      }).refusePercent,
    ).toBe(85);
  });
});

describe("background jobs", () => {
  test.each([
    [0, false, InstanceCapacityState.Healthy],
    [10 * MINUTE - 1, false, InstanceCapacityState.Healthy],
    [10 * MINUTE, false, InstanceCapacityState.NearLimit],
    [3 * MINUTE, true, InstanceCapacityState.NearLimit],
    [2 * MINUTE, true, InstanceCapacityState.NearLimit],
    [2 * MINUTE - 1, true, InstanceCapacityState.Healthy],
  ])(
    "an oldest job that waited %s ms (near before: %s) is %s",
    (ms: number, wasNearLimit: boolean, state: InstanceCapacityState) => {
      expect(queueWaiting(ms, wasNearLimit).state).toBe(state);
    },
  );

  test("names the queue furthest past its own limit (#12931)", () => {
    const result: InstanceCapacityResult = queueWaiting(MINUTE, false, [
      { queue: "Telemetry", oldestWaitingMs: 12 * MINUTE },
      { queue: "MonitorIngest", oldestWaitingMs: 5 * MINUTE },
    ]);

    // MonitorIngest's limit is two minutes, Telemetry's ten.
    expect(result.state).toBe(InstanceCapacityState.NearLimit);
    expect(result.queue).toEqual({
      queue: "MonitorIngest",
      oldestWaitingMs: 5 * MINUTE,
    });
  });

  test("names the queue whose oldest job waited longest while none is past its limit", () => {
    const result: InstanceCapacityResult = queueWaiting(MINUTE, false, [
      { queue: "Telemetry", oldestWaitingMs: 8 * MINUTE },
      { queue: "MonitorIngest", oldestWaitingMs: MINUTE },
    ]);

    expect(result.state).toBe(InstanceCapacityState.Healthy);
    expect(result.queue).toEqual({
      queue: "Telemetry",
      oldestWaitingMs: 8 * MINUTE,
    });
  });

  test("a queue that could not be read makes it Unknown unless another is behind", () => {
    expect(queueWaiting(null, true).state).toBe(InstanceCapacityState.Unknown);
    expect(
      queueWaiting(MINUTE, true, [
        { queue: "Telemetry", oldestWaitingMs: null },
      ]).state,
    ).toBe(InstanceCapacityState.Unknown);
    expect(
      queueWaiting(15 * MINUTE, false, [
        { queue: "Telemetry", oldestWaitingMs: null },
      ]).state,
    ).toBe(InstanceCapacityState.NearLimit);
    expect(
      InstanceCapacityUtil.evaluateQueues({
        readings: [],
        isTelemetryWriterShedding: false,
        wasNearLimit: false,
      }).state,
    ).toBe(InstanceCapacityState.Unknown);
  });

  test("a Telemetry queue behind while the telemetry writers shed is theirs to fix", () => {
    const shedding: (queue: string) => InstanceCapacitySetting = (
      queue: string,
    ): InstanceCapacitySetting => {
      return InstanceCapacityUtil.evaluateQueues({
        readings: [{ queue, oldestWaitingMs: 20 * MINUTE }],
        isTelemetryWriterShedding: true,
        wasNearLimit: false,
      }).setting;
    };

    expect(shedding(INSTANCE_CAPACITY_TELEMETRY_QUEUE)).toBe(
      InstanceCapacitySetting.TelemetryWriters,
    );
    expect(shedding("Worker")).toBe(InstanceCapacitySetting.Workers);
    expect(
      InstanceCapacityUtil.evaluateQueues({
        readings: [{ queue: "Telemetry", oldestWaitingMs: 20 * MINUTE }],
        isTelemetryWriterShedding: false,
        wasNearLimit: false,
      }).setting,
    ).toBe(InstanceCapacitySetting.Workers);
  });

  test("reads the telemetry, monitor ingest and worker queues, and every queue the critical workers take (#13072)", () => {
    expect([...INSTANCE_CAPACITY_QUEUES]).toEqual([
      "Telemetry",
      "MonitorIngest",
      "Worker",
      "WorkerCritical",
      "WorkerNotifications",
      "TelemetryMonitorEvaluation",
      "RecordCreatedFollowUp",
    ]);
  });
});

describe("PostgreSQL connections", () => {
  test.each([
    [79, false, InstanceCapacityState.Healthy],
    [80, false, InstanceCapacityState.NearLimit],
    [75, true, InstanceCapacityState.NearLimit],
    [70, true, InstanceCapacityState.NearLimit],
    [69, true, InstanceCapacityState.Healthy],
  ])(
    "%s of 100 in use (near before: %s) is %s",
    (inUse: number, wasNearLimit: boolean, state: InstanceCapacityState) => {
      expect(postgresAt(inUse, wasNearLimit).state).toBe(state);
    },
  );

  test("connections that could not be read are Unknown", () => {
    for (const reading of [
      null,
      { inUse: 10, max: 0 },
      { inUse: Number.NaN, max: 100 },
    ]) {
      expect(
        InstanceCapacityUtil.evaluatePostgres({ reading, wasNearLimit: true })
          .state,
      ).toBe(InstanceCapacityState.Unknown);
    }
  });

  test("is critical from 90%", () => {
    expect(InstanceCapacityUtil.isCritical(postgresAt(89, false))).toBe(false);
    expect(InstanceCapacityUtil.isCritical(postgresAt(90, false))).toBe(true);
  });
});

describe("PostgreSQL's connections behind PgBouncer (#12913)", () => {
  const behind: (
    pgbouncer: InstanceCapacityPgBouncerReading | null,
    wasNearLimit?: boolean,
  ) => InstanceCapacityResult = (
    pgbouncer: InstanceCapacityPgBouncerReading | null,
    wasNearLimit: boolean = false,
  ): InstanceCapacityResult => {
    return InstanceCapacityUtil.evaluate({
      // PostgreSQL's own count, where the pools hold it: 36% of 497.
      facts: facts({ postgres: { inUse: 180, max: 497 }, pgbouncer }),
      nearLimitBefore: {
        [InstanceCapacityCheck.PostgresConnections]: wasNearLimit,
      },
    }).find((result: InstanceCapacityResult) => {
      return result.check === InstanceCapacityCheck.PostgresConnections;
    })!;
  };
  const pools: (
    clientsWaiting: Array<number>,
    maxWaitMs: number,
  ) => InstanceCapacityPgBouncerReading = (
    clientsWaiting: Array<number>,
    maxWaitMs: number,
  ): InstanceCapacityPgBouncerReading => {
    return {
      clientsWaiting,
      maxWaitMs,
      serverConnections: 180,
      poolSize: 180,
    };
  };
  const en: Translator = adminTranslator("en");

  test("full pools with no client waiting are healthy, judged by PgBouncer's pool", () => {
    const result: InstanceCapacityResult = behind(pools([0, 0], 0));

    expect(result.state).toBe(InstanceCapacityState.Healthy);
    expect(result.setting).toBe(InstanceCapacitySetting.PgBouncerPools);
    expect(result.postgres).toBeUndefined();
    expect(InstanceCapacityUtil.getWords(result, en).measure).toBe(
      "No client waits in PgBouncer for a connection to PostgreSQL. Its pool holds 180 of the 180 connections it may open.",
    );
  });

  test("a client that has waited a second is near the limit, and critical from ten", () => {
    const near: InstanceCapacityResult = behind(pools([2, 4], 1500));

    expect(near.state).toBe(InstanceCapacityState.NearLimit);
    expect(InstanceCapacityUtil.isCritical(near)).toBe(false);
    expect(
      InstanceCapacityUtil.isCritical(behind(pools([2, 4], 10 * 1000))),
    ).toBe(true);

    const words: InstanceCapacityWords = InstanceCapacityUtil.getWords(
      near,
      en,
    );

    expect(words.title).toBe("PostgreSQL connections");
    expect(words.measure).toBe(
      "Clients wait in PgBouncer for a connection to PostgreSQL, the longest for 2\u00A0seconds. Its pool holds 180 of the 180 connections it may open.",
    );
    expect(words.limits).toEqual([
      "Near the limit once a client has waited 1\u00A0second in PgBouncer, or clients wait at two reads a second apart; healthy again once none waits.",
      "Critical once one has waited 10\u00A0seconds: master admins are emailed again.",
    ]);
    // Judged by the wait, not by a share of a limit.
    expect(InstanceCapacityUtil.getObservedPercent(near)).toBeUndefined();
    expect(
      InstanceCapacityUtil.getNearLimitPercent(near.check, near),
    ).toBeUndefined();
  });

  test("clients waiting at both reads are near, however briefly; once near, until none waits", () => {
    const briefly: InstanceCapacityResult = behind(pools([1, 3], 200));

    expect(briefly.state).toBe(InstanceCapacityState.NearLimit);
    expect(InstanceCapacityUtil.getWords(briefly, en).measure).toBe(
      "Clients wait in PgBouncer for a connection to PostgreSQL, none of them yet for a second. Its pool holds 180 of the 180 connections it may open.",
    );
    expect(behind(pools([0, 2], 200)).state).toBe(
      InstanceCapacityState.Healthy,
    );
    expect(behind(pools([0, 2], 200), true).state).toBe(
      InstanceCapacityState.NearLimit,
    );
    expect(behind(pools([0, 0], 0), true).state).toBe(
      InstanceCapacityState.Healthy,
    );
  });

  test("a PgBouncer that could not be read is Unknown, with PgBouncer's limits and setting still", () => {
    const result: InstanceCapacityResult = behind(null);

    expect(result.state).toBe(InstanceCapacityState.Unknown);
    expect(result.setting).toBe(InstanceCapacitySetting.PgBouncerPools);
    expect(InstanceCapacityUtil.getWords(result, en).limits[0]).toContain(
      "in PgBouncer",
    );
  });

  test("names PgBouncer's pool with max_connections, for each install, and never to turn PgBouncer on", () => {
    expect(
      InstanceCapacityUtil.getSettingSentence(
        InstanceCapacitySetting.PgBouncerPools,
        ServerInstallKind.Kubernetes,
      ).slots,
    ).toEqual({
      poolSize: "pgbouncer.defaultPoolSize",
      maxDbConnections: "pgbouncer.maxDbConnections",
      maxConnections: "max_connections",
      upgrade: "helm upgrade",
    });
    expect(
      InstanceCapacityUtil.getSettingSentence(
        InstanceCapacitySetting.PgBouncerPools,
        ServerInstallKind.DockerCompose,
      ).slots,
    ).toEqual({
      poolSize: "PGBOUNCER_DEFAULT_POOL_SIZE",
      maxDbConnections: "PGBOUNCER_MAX_DB_CONNECTIONS",
      maxConnections: "POSTGRES_MAX_CONNECTIONS",
    });

    for (const installKind of [
      ServerInstallKind.Kubernetes,
      ServerInstallKind.DockerCompose,
      ServerInstallKind.Unknown,
    ]) {
      const sentence: InstanceCapacitySettingSentence =
        InstanceCapacityUtil.getSettingSentence(
          InstanceCapacitySetting.PgBouncerPools,
          installKind,
        );

      expect(sentence.template).not.toMatch(/turn on pgbouncer/i);
      expect(Object.values(sentence.slots)).not.toContain(
        "pgbouncer.enabled: true",
      );
      expect(Object.values(sentence.slots)).not.toContain(
        "COMPOSE_PROFILES=pgbouncer",
      );
    }
  });

  test("reads back as it was sent", () => {
    const result: InstanceCapacityResult = behind(pools([2, 4], 1500));

    expect(
      InstanceCapacityUtil.parseResult(JSON.parse(JSON.stringify(result))),
    ).toEqual(result);
  });

  test("PostgreSQL reached directly keeps its own measure and advice", () => {
    const direct: InstanceCapacityResult = InstanceCapacityUtil.evaluate({
      facts: facts(),
    }).find((result: InstanceCapacityResult) => {
      return result.check === InstanceCapacityCheck.PostgresConnections;
    })!;

    expect(direct.setting).toBe(InstanceCapacitySetting.PgBouncer);
    expect(direct.postgres).toEqual({ inUse: 20, max: 100, percent: 20 });
    expect(direct.pgbouncer).toBeUndefined();
  });
});

describe("PostgreSQL's disk (#12766)", () => {
  const diskAt: (
    percent: number,
    wasNearLimit: boolean,
    source?: PostgresVolumeSource,
  ) => InstanceCapacityResult = (
    percent: number,
    wasNearLimit: boolean,
    source: PostgresVolumeSource = PostgresVolumeSource.Chart,
  ): InstanceCapacityResult => {
    return InstanceCapacityUtil.evaluatePostgresDisk({
      reading: {
        totalBytes: 100 * GB,
        usedBytes: percent * GB,
        source: source,
      },
      wasNearLimit,
    });
  };

  test.each([
    [79, false, InstanceCapacityState.Healthy],
    [80, false, InstanceCapacityState.NearLimit],
    [76, true, InstanceCapacityState.NearLimit],
    [74, true, InstanceCapacityState.Healthy],
  ])(
    "%s%% used (near before: %s) is %s",
    (percent: number, wasNearLimit: boolean, state: InstanceCapacityState) => {
      expect(diskAt(percent, wasNearLimit).state).toBe(state);
    },
  );

  test("the thresholds are OneUptime Health's: near from 80%, critical from 90%", () => {
    expect([
      POSTGRES_DISK_NEAR_LIMIT_PERCENT,
      POSTGRES_DISK_HEALTHY_BELOW_PERCENT,
      POSTGRES_DISK_CRITICAL_PERCENT,
    ]).toEqual([80, 75, 90]);
    expect(InstanceCapacityUtil.isCritical(diskAt(89, false))).toBe(false);
    expect(InstanceCapacityUtil.isCritical(diskAt(90, false))).toBe(true);
  });

  test("names the setting that grows the volume where it is", () => {
    expect(diskAt(85, false, PostgresVolumeSource.Chart).setting).toBe(
      InstanceCapacitySetting.PostgresDiskChart,
    );
    expect(diskAt(85, false, PostgresVolumeSource.Cnpg).setting).toBe(
      InstanceCapacitySetting.PostgresDiskCnpg,
    );
    expect(diskAt(85, false, PostgresVolumeSource.External).setting).toBe(
      InstanceCapacitySetting.PostgresDiskExternal,
    );
    expect(
      InstanceCapacityUtil.getSettingSentence(
        InstanceCapacitySetting.PostgresDiskExternal,
        ServerInstallKind.DockerCompose,
      ).slots,
    ).toEqual({ size: "POSTGRES_VOLUME_SIZE_BYTES" });
    expect(
      InstanceCapacityUtil.getSettingSentence(
        InstanceCapacitySetting.PostgresDiskChart,
        ServerInstallKind.Kubernetes,
      ).slots,
    ).toEqual({
      size: "postgresql.primary.persistence.size",
      upgrade: "helm upgrade",
    });
  });

  test("a size the install does not tell is nothing to measure; a read that failed is Unknown", () => {
    const notTold: InstanceCapacityResult =
      InstanceCapacityUtil.evaluatePostgresDisk({
        reading: { totalBytes: null, usedBytes: null },
        wasNearLimit: true,
      });

    expect(notTold.state).toBe(InstanceCapacityState.Unknown);
    expect(notTold.isNotApplicable).toBe(true);

    for (const reading of [
      null,
      undefined,
      { totalBytes: 100 * GB, usedBytes: null },
    ]) {
      const result: InstanceCapacityResult =
        InstanceCapacityUtil.evaluatePostgresDisk({
          reading,
          wasNearLimit: true,
        });

      expect([result.state, result.isNotApplicable]).toEqual([
        InstanceCapacityState.Unknown,
        undefined,
      ]);
    }
  });

  test("says what its databases and WAL take, in the reader's words, and reads back", () => {
    const result: InstanceCapacityResult = diskAt(84, false);
    const words: InstanceCapacityWords = InstanceCapacityUtil.getWords(
      result,
      adminTranslator("en"),
    );

    expect(words.title).toBe("PostgreSQL disk");
    expect(words.measure).toBe(
      "PostgreSQL's volume is 84% full: 84 GB of 100 GB used, by its databases and WAL.",
    );
    expect(words.limits).toEqual([
      "Near the limit from 80%, healthy again below 75%.",
      "Critical from 90%: master admins are emailed again.",
    ]);
    expect(
      InstanceCapacityUtil.parseResult(JSON.parse(JSON.stringify(result))),
    ).toEqual(result);
    expect(InstanceCapacityUtil.getObservedPercent(result)).toBe(84);
    expect(InstanceCapacityUtil.getCurrentValue(result)).toEqual({
      value: 84 * GB,
      limit: 100 * GB,
    });
  });
});

describe("global probes", () => {
  test.each([
    // 10% late, and ten monitors: near.
    [10, 100, false, InstanceCapacityState.NearLimit],
    [9, 100, false, InstanceCapacityState.Healthy],
    // 18% late, but fewer than ten monitors: a small probe is not behind.
    [9, 50, false, InstanceCapacityState.Healthy],
    [10, 50, false, InstanceCapacityState.NearLimit],
    // Once near, until fewer than 2% are late.
    [3, 100, true, InstanceCapacityState.NearLimit],
    [2, 100, true, InstanceCapacityState.NearLimit],
    [1, 100, true, InstanceCapacityState.Healthy],
  ])(
    "%s of %s monitors late (near before: %s) is %s",
    (
      late: number,
      monitors: number,
      wasNearLimit: boolean,
      state: InstanceCapacityState,
    ) => {
      expect(probes([probe(late, monitors)], wasNearLimit).state).toBe(state);
    },
  );

  test("names the probe furthest behind", () => {
    const result: InstanceCapacityResult = probes(
      [
        probe(10, 100, "Probe EU"),
        probe(40, 100, "Probe US"),
        probe(0, 10, "Probe Asia"),
      ],
      false,
    );

    expect(result.state).toBe(InstanceCapacityState.NearLimit);
    expect(result.probe).toEqual({
      probeId: "id-Probe US",
      probeName: "Probe US",
      monitors: 100,
      late: 40,
      percent: 40,
    });
    expect(result.connectedProbes).toBe(3);
  });

  test("names the probe near its limit, not a small one further behind", () => {
    const result: InstanceCapacityResult = probes(
      [probe(5, 10, "Small"), probe(20, 100, "Big")],
      false,
    );

    expect(result.state).toBe(InstanceCapacityState.NearLimit);
    expect(result.probe?.probeName).toBe("Big");
  });

  test("probes that could not be read are Unknown, and held", () => {
    const result: InstanceCapacityResult = probes(null, true, null);

    expect(result.state).toBe(InstanceCapacityState.Unknown);
    expect(result.isNotApplicable).toBeUndefined();
  });

  test("no connected global probe is Unknown; with no global probe at all, nothing is left to measure", () => {
    const disconnected: InstanceCapacityResult = probes([], true, true);
    const none: InstanceCapacityResult = probes([], true, false);

    expect(disconnected.state).toBe(InstanceCapacityState.Unknown);
    expect(disconnected.connectedProbes).toBe(0);
    expect(disconnected.isNotApplicable).toBeUndefined();

    expect(none.state).toBe(InstanceCapacityState.Unknown);
    expect(none.isNotApplicable).toBe(true);
  });

  test("connected probes with no monitor to check are healthy", () => {
    const result: InstanceCapacityResult = probes([probe(0, 0)], true);

    expect(result.state).toBe(InstanceCapacityState.Healthy);
    expect(result.probe).toBeUndefined();
  });

  test("a count past the monitors' is read as all of them", () => {
    expect(probes([probe(500, 100)], false).probe?.percent).toBe(100);
  });
});

describe("what a check says, in English", () => {
  const words: (result: InstanceCapacityResult) => InstanceCapacityWords = (
    result: InstanceCapacityResult,
  ): InstanceCapacityWords => {
    return InstanceCapacityUtil.getWords(result, ENGLISH);
  };

  test("Valkey: how full, against its limit and where ingest refuses telemetry", () => {
    const said: InstanceCapacityWords = words(
      InstanceCapacityUtil.evaluateValkey({
        readings: [
          {
            instance: InstanceCapacityValkey.QueueValkey,
            usedBytes: 2.9 * GB,
            maxBytes: 4 * GB,
          },
        ],
        refusePercent: 85,
        wasNearLimit: false,
      }),
    );

    expect(said.title).toBe("Valkey memory");
    expect(said.state).toBe("Near the limit");
    expect(said.measure).toBe(
      "Queue Valkey uses 72.5% of its 4\u00A0GB memory limit.",
    );
    // And where it turns critical: OneUptime Health's one rule (#12768).
    expect(said.limits).toEqual([
      "Near the limit from 70%, healthy again below 60%.",
      "Bulk telemetry is refused from 85%.",
      "Critical from 85%: master admins are emailed again, and sent an outage notification by push and SMS.",
    ]);
    expect(said.setting.template).toBe(
      INSTANCE_CAPACITY_SETTINGS[InstanceCapacitySetting.ValkeyMemory].template,
    );
    expect(said.setting.slots).toEqual({
      memoryLimit: "valkey.master.resources.limits.memory",
      maxmemory: "valkey.maxmemory",
      compose: "VALKEY_MAX_MEMORY",
      external: "maxmemory",
    });
    expect(said.setting.values).toEqual({
      share: "75%",
      persistenceShare: "60%",
    });
    expect(
      ENGLISH.translateTemplate(said.setting.template, {
        ...said.setting.values,
        ...said.setting.slots,
      }),
    ).toBe(
      "Give Valkey more memory: raise valkey.master.resources.limits.memory, of which Valkey uses 75% (60% with persistence), or set valkey.maxmemory. On Docker Compose, raise VALKEY_MAX_MEMORY. On an external Valkey, raise its maxmemory.",
    );
  });

  test("Valkey with no limit, and with shedding off", () => {
    const noLimit: InstanceCapacityWords = words(
      InstanceCapacityUtil.evaluateValkey({
        readings: [
          {
            instance: InstanceCapacityValkey.Valkey,
            usedBytes: 2.5 * GB,
            maxBytes: 0,
          },
        ],
        refusePercent: 85,
        wasNearLimit: false,
      }),
    );

    expect(noLimit.measure).toBe(
      "Valkey has no memory limit: it uses 2.5\u00A0GB, and can grow until the server it runs on runs out of memory.",
    );
    // Ingest has no share of a missing maxmemory to refuse telemetry at.
    expect(noLimit.limits).toEqual([
      "Near the limit from 70%, healthy again below 60%.",
      "Critical from 85%: master admins are emailed again, and sent an outage notification by push and SMS.",
    ]);

    expect(words({ ...valkeyAt(50, false), refusePercent: 0 }).limits).toEqual([
      "Near the limit from 70%, healthy again below 60%.",
      "Critical from 85%: master admins are emailed again, and sent an outage notification by push and SMS.",
    ]);

    // Refusing from lower down: critical from there (#12768).
    expect(words({ ...valkeyAt(50, false), refusePercent: 75 }).limits).toEqual(
      [
        "Near the limit from 70%, healthy again below 60%.",
        "Bulk telemetry is refused from 75%.",
        "Critical from 75%: master admins are emailed again, and sent an outage notification by push and SMS.",
      ],
    );
  });

  test("a share is never shown at a line it has not reached", () => {
    expect(InstanceCapacityUtil.formatPercent(69.96, ENGLISH)).toBe("69.9%");
    expect(InstanceCapacityUtil.formatPercent(70, ENGLISH)).toBe("70%");
    expect(InstanceCapacityUtil.formatPercent(12.34, ENGLISH)).toBe("12.3%");
  });

  test("background jobs: the oldest job's wait in words, or none worth saying", () => {
    expect(
      words(
        queueWaiting(14 * MINUTE + 30 * 1000, false, [
          { queue: "Telemetry", oldestWaitingMs: 0 },
        ]),
      ).measure,
    ).toBe("The oldest job in the Worker queue has waited 14 minutes.");
    expect(words(queueWaiting(2 * 60 * MINUTE, false)).measure).toBe(
      "The oldest job in the Worker queue has waited 2 hours.",
    );
    expect(words(queueWaiting(30 * 1000, false)).measure).toBe(
      INSTANCE_CAPACITY_MEASURES.queueNoneWaiting,
    );
    // And where every queue turns critical (#12768).
    expect(words(queueWaiting(0, false)).limits).toEqual([
      "Near the limit from 10 minutes, healthy again below 2 minutes.",
      "Critical once its oldest job has waited 1 hour: master admins are emailed again.",
    ]);
  });

  test("background jobs: the limits of the queue named, which can be under a minute (#12931)", () => {
    const critical: InstanceCapacityResult =
      InstanceCapacityUtil.evaluateQueues({
        readings: [
          { queue: "Worker", oldestWaitingMs: 0 },
          { queue: "WorkerCritical", oldestWaitingMs: 40 * 1000 },
        ],
        isTelemetryWriterShedding: false,
        wasNearLimit: true,
      });

    expect(critical.state).toBe(InstanceCapacityState.NearLimit);
    expect(words(critical).measure).toBe(
      "The oldest job in the WorkerCritical queue has waited 40 seconds.",
    );
    expect(words(critical).limits).toEqual([
      "Near the limit from 2 minutes, healthy again below 30 seconds.",
      "Critical once its oldest job has waited 1 hour: master admins are emailed again.",
    ]);
    expect(
      words(
        InstanceCapacityUtil.evaluateQueues({
          readings: [
            { queue: "WorkerNotifications", oldestWaitingMs: 6 * MINUTE },
          ],
          isTelemetryWriterShedding: false,
          wasNearLimit: false,
        }),
      ).limits,
    ).toEqual([
      "Near the limit from 5 minutes, healthy again below 1 minute.",
      "Critical once its oldest job has waited 1 hour: master admins are emailed again.",
    ]);
    expect(InstanceCapacityUtil.formatDuration(1000, ENGLISH)).toBe("1 second");
  });

  test("the setting for the workers and for the telemetry writers names both installs when the install is unknown (#13030)", () => {
    const sentence: (
      setting: InstanceCapacitySetting,
      overrides?: Partial<InstanceCapacityResult>,
    ) => string = (
      setting: InstanceCapacitySetting,
      overrides: Partial<InstanceCapacityResult> = {},
    ): string => {
      const said: InstanceCapacityWords = words({
        ...queueWaiting(0, false),
        setting,
        ...overrides,
      });

      return ENGLISH.translateTemplate(said.setting.template, {
        ...said.setting.values,
        ...said.setting.slots,
      });
    };

    expect(sentence(InstanceCapacitySetting.Workers)).toBe(
      "Let more workers run: on Docker Compose, start the worker profile of docker-compose.scale.yml and raise WORKER_REPLICAS; on Kubernetes, raise worker.keda.maxReplicas with KEDA, or worker.replicaCount.",
    );
    expect(
      sentence(InstanceCapacitySetting.Workers, {
        installKind: ServerInstallKind.Unknown,
        queueJobsRunBy: QueueJobsRunBy.App,
      }),
    ).toBe(
      "The app runs the background jobs: on Docker Compose, give it more memory and CPU or start the worker profile of docker-compose.scale.yml (COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml and COMPOSE_PROFILES=worker in config.env, with DISABLE_QUEUE_WORKERS=true); on Kubernetes, raise app.replicaCount (app.keda.maxReplicas with KEDA), or turn on the worker tier (worker.enabled).",
    );
    expect(
      sentence(InstanceCapacitySetting.Workers, {
        installKind: ServerInstallKind.Unknown,
        queueJobsRunBy: QueueJobsRunBy.Workers,
      }),
    ).toBe(
      "Let more workers run: on Docker Compose, raise WORKER_REPLICAS or WORKER_CONCURRENCY in config.env; on Kubernetes, raise worker.keda.maxReplicas with KEDA, or worker.replicaCount.",
    );
    expect(
      sentence(InstanceCapacitySetting.Workers, {
        installKind: ServerInstallKind.Unknown,
        queueJobsRunBy: QueueJobsRunBy.CriticalWorkers,
      }),
    ).toBe(
      "Let more critical workers run: on Docker Compose, raise CRITICAL_WORKER_REPLICAS in config.env; on Kubernetes, raise criticalWorker.keda.maxReplicas with KEDA, or criticalWorker.replicaCount.",
    );
    expect(sentence(InstanceCapacitySetting.TelemetryWriters)).toBe(
      "The telemetry writers are turning inserts away: on Docker Compose, raise TELEMETRY_WRITER_REPLICAS in config.env; on Kubernetes, raise telemetryWriter.replicaCount in the Helm values.",
    );
  });

  test("PostgreSQL: the share in use, and its connections", () => {
    const said: InstanceCapacityWords = words(
      InstanceCapacityUtil.evaluatePostgres({
        reading: { inUse: 1234, max: 1500 },
        wasNearLimit: false,
      }),
    );

    expect(said.measure).toBe(
      "PostgreSQL has 82.2% of its connections in use: 1,234 of 1,500.",
    );
    // And where the doctor and the alerts call it something to fix (#12768).
    expect(said.limits).toEqual([
      "Near the limit from 80%, healthy again below 70%.",
      "Critical from 90%: master admins are emailed again, and sent an outage notification by push and SMS.",
    ]);
    expect(said.setting.slots).toEqual({
      composeMaxConnections: "POSTGRES_MAX_CONNECTIONS",
      pgbouncer: "pgbouncer.enabled: true",
      maxOpenConnections: "deployment.databaseMaxOpenConnections",
      maxConnections: "max_connections",
    });
    expect(
      ENGLISH.translateTemplate(said.setting.template, {
        ...said.setting.values,
        ...said.setting.slots,
      }),
    ).toBe(
      "Turn on PgBouncer or raise PostgreSQL's connection limit: on Docker Compose, start the pgbouncer profile of docker-compose.scale.yml or raise POSTGRES_MAX_CONNECTIONS in config.env; on Kubernetes, set pgbouncer.enabled: true, lower deployment.databaseMaxOpenConnections, or raise PostgreSQL's max_connections.",
    );
  });

  test("ClickHouse's disk: the fullest disk, its lines, and the setting for how the server was installed", () => {
    const said: InstanceCapacityWords = words(
      InstanceCapacityUtil.evaluateClickhouseDisk({
        readings: [
          {
            host: "chi-oneuptime-0-0",
            diskName: "default",
            usedBytes: 81 * GB,
            totalBytes: 100 * GB,
          },
        ],
        installKind: ServerInstallKind.Kubernetes,
        wasNearLimit: false,
      }),
    );

    expect(said.title).toBe("ClickHouse disk");
    expect(said.state).toBe("Near the limit");
    expect(said.measure).toBe(
      "ClickHouse's disk default on chi-oneuptime-0-0 is 81% full: 81 GB of 100 GB used.",
    );
    // And when it fills (#12799): days ahead, however full it is.
    expect(said.limits).toEqual([
      "Near the limit from 80%, healthy again below 75%.",
      "Critical from 90%: master admins are emailed again, and sent an outage notification by push and SMS.",
      "Near the limit too once it is forecast to fill within 14 days; within 3 days, master admins are emailed again.",
    ]);
    expect(said.setting.slots).toEqual({
      size: "clickhouse.persistence.size",
      altinitySize: "clickhouseOperator.altinity.persistence.size",
      upgrade: "helm upgrade",
    });

    // Docker Compose: the server's own disk, which holds ClickHouse's volume.
    const compose: InstanceCapacityWords = words(
      InstanceCapacityUtil.evaluateClickhouseDisk({
        readings: clickhouseDisksAt({ "clickhouse/default": 85 }),
        installKind: ServerInstallKind.DockerCompose,
        wasNearLimit: false,
      }),
    );

    expect(compose.setting.template).toContain(
      "grow the disk of the server Docker Compose runs on",
    );
    expect(compose.setting.slots).toEqual({ volume: "clickhouse" });

    // A threshold set on the ClickHouse page moves both lines.
    expect(words(clickhouseDiskAt(60, false, 95)).limits).toEqual([
      "Near the limit from 95%, healthy again below 90%.",
      "Critical from 95%: master admins are emailed again, and sent an outage notification by push and SMS.",
      "Near the limit too once it is forecast to fill within 14 days; within 3 days, master admins are emailed again.",
    ]);
  });

  test("global probes: the probe furthest behind, by its name", () => {
    const said: InstanceCapacityWords = words(
      probes([probe(12, 100, "Probe EU")], false),
    );

    expect(said.measure).toBe(
      "Probe EU is more than 5 minutes late on 12% of its monitors: 12 of 100.",
    );
    expect(said.limits).toEqual([
      "Near the limit once a probe is late on 10% of its monitors and on at least 10, healthy again below 2%.",
    ]);
    expect(said.setting.slots).toEqual({
      replicaCount: "replicaCount",
      monitoringWorkers: "monitoringWorkers",
      monitorFetchLimit: "monitorFetchLimit",
      // Docker Compose runs two global probes, each set by its own settings.
      compose1: "GLOBAL_PROBE_1_MONITORING_WORKERS",
      name1: "GLOBAL_PROBE_1_NAME",
      compose2: "GLOBAL_PROBE_2_MONITORING_WORKERS",
      name2: "GLOBAL_PROBE_2_NAME",
    });
  });

  test("global probes with nothing to measure, and a check that could not be read", () => {
    expect(words(probes([], false)).measure).toBe(
      "No global probe is connected.",
    );
    expect(words(probes([probe(0, 0)], false)).measure).toBe(
      "No global probe has a monitor to check yet.",
    );
    expect(words(probes(null, false)).measure).toBe(
      "This could not be measured just now.",
    );
    expect(words(postgresAt(Number.NaN, false)).measure).toBe(
      "This could not be measured just now.",
    );
    expect(words(probes(null, false)).state).toBe("Unknown");
  });

  test("every setting's slots are the placeholders of its sentence", () => {
    for (const setting of Object.values(InstanceCapacitySetting)) {
      const said: InstanceCapacityWords = words({
        ...queueWaiting(0, false),
        setting,
      });

      expect(
        [
          ...Object.keys(said.setting.slots),
          ...Object.keys(said.setting.values),
        ].sort(),
      ).toEqual(getTemplatePlaceholders(said.setting.template).sort());
    }

    for (const runBy of Object.values(QueueJobsRunBy)) {
      const said: InstanceCapacityWords = words({
        ...queueWaiting(0, false),
        setting: InstanceCapacitySetting.Workers,
        installKind: ServerInstallKind.Unknown,
        queueJobsRunBy: runBy,
      });

      expect(
        [
          ...Object.keys(said.setting.slots),
          ...Object.keys(said.setting.values),
        ].sort(),
      ).toEqual(getTemplatePlaceholders(said.setting.template).sort());
    }
  });
});

describe("what a check says, in the reader's language", () => {
  test("German: the words and figures of the Admin Dashboard's locale", () => {
    const german: Translator = adminTranslator("de");
    const said: InstanceCapacityWords = InstanceCapacityUtil.getWords(
      InstanceCapacityUtil.evaluatePostgres({
        reading: { inUse: 1234, max: 1500 },
        wasNearLimit: false,
      }),
      german,
    );

    expect(said.measure).toBe(
      "PostgreSQL nutzt 82,2\u00A0% seiner Verbindungen: 1.234 von 1.500.",
    );
    expect(said.limits[0]).toBe(
      "Nahe am Grenzwert ab 80\u00A0%, wieder fehlerfrei unter 70\u00A0%.",
    );
  });

  test("Persian: a wait in its plural and its digits", () => {
    const persian: Translator = adminTranslator("fa");
    const said: InstanceCapacityWords = InstanceCapacityUtil.getWords(
      queueWaiting(14 * MINUTE, true),
      persian,
    );

    expect(said.measure).toContain("۱۴");
    expect(said.measure).not.toMatch(/[0-9]/);
    expect(said.measure).toContain("Worker");
  });

  /*
   * The server's files held "{{count}} second" as a key of its own, and no
   * "{{count}} seconds_one", so the email said "1 Sekunden" in German where
   * the Capacity page said "1 Sekunde" (#13096).
   */
  test("a wait of a second reads German's and French's singular in the email", () => {
    const formatIn: (language: string, seconds: number) => string = (
      language: string,
      seconds: number,
    ): string => {
      return InstanceCapacityUtil.formatDuration(
        seconds * 1000,
        getServerTranslator(language, { readByAPerson: true }),
      );
    };

    expect(formatIn("de", 1)).toBe("1 Sekunde");
    expect(formatIn("de", 30)).toBe("30 Sekunden");
    expect(formatIn("fr", 1)).toBe("1 seconde");
    expect(formatIn("fr", 30)).toBe("30 secondes");
  });

  test.each(TRANSLATED_LANGUAGES)(
    "%s words a wait under a minute in the email as the Capacity page does",
    (language: string) => {
      const email: Translator = getServerTranslator(language, {
        readByAPerson: true,
      });
      const page: Translator = adminTranslator(language);

      // 21 is "one" in Russian and 2 "two" in Arabic: each the page's form.
      for (const seconds of [1, 2, 5, 21, 30]) {
        expect([
          seconds,
          InstanceCapacityUtil.formatDuration(seconds * 1000, email),
        ]).toEqual([
          seconds,
          InstanceCapacityUtil.formatDuration(seconds * 1000, page),
        ]);
      }
    },
  );

  test("every word a check can say is in every admin locale, with its placeholders", () => {
    const keys: Array<string> = [
      ...Object.values(INSTANCE_CAPACITY_TITLES),
      ...Object.values(INSTANCE_CAPACITY_STATES),
      ...Object.values(INSTANCE_CAPACITY_MEASURES),
      ...Object.values(INSTANCE_CAPACITY_LIMITS),
      ...Object.values(INSTANCE_CAPACITY_SETTINGS).map(
        (setting: { template: string }): string => {
          return setting.template;
        },
      ),
      ...Object.values(INSTANCE_CAPACITY_WORKERS_SETTINGS_FOR_BOTH).map(
        (setting: { template: string }): string => {
          return setting.template;
        },
      ),
    ];

    for (const language of TRANSLATED_LANGUAGES) {
      const locale: Record<string, unknown> = readAdminDashboardLocale(
        language,
      ) as Record<string, unknown>;
      const server: Translator = getServerTranslator(language, {
        readByAPerson: true,
      });

      for (const key of keys) {
        expect({ language, key, has: typeof locale[key] }).toEqual({
          language,
          key,
          has: "string",
        });
        expect(getTemplatePlaceholders(String(locale[key])).sort()).toEqual(
          getTemplatePlaceholders(key).sort(),
        );
      }

      for (const setting of [
        ...Object.values(INSTANCE_CAPACITY_SETTINGS),
        ...Object.values(INSTANCE_CAPACITY_WORKERS_SETTINGS_FOR_BOTH),
      ]) {
        const translated: string = server.translateText(setting.template) || "";

        expect({
          language,
          template: setting.template,
          translated: translated.length > 0 && translated !== setting.template,
        }).toEqual({
          language,
          template: setting.template,
          translated: true,
        });
        expect(getTemplatePlaceholders(translated).sort()).toEqual(
          getTemplatePlaceholders(setting.template).sort(),
        );
      }
    }
  });
});

describe("the API's answer, read back", () => {
  test("every result survives the round trip", () => {
    const answer: InstanceCapacityAnswer = {
      results: InstanceCapacityUtil.evaluate({
        facts: facts({
          valkey: [
            {
              instance: InstanceCapacityValkey.Valkey,
              usedBytes: 90,
              maxBytes: 100,
            },
          ],
          queues: [{ queue: "Worker", oldestWaitingMs: 11 * MINUTE }],
          probes: [],
          hasGlobalProbes: false,
        }),
      }),
      checkedAt: "2026-12-03T10:00:00.000Z",
    };

    expect(
      InstanceCapacityUtil.parseAnswer(JSON.parse(JSON.stringify(answer))),
    ).toEqual(answer);
  });

  test("what it cannot read is left out", () => {
    expect(InstanceCapacityUtil.parseAnswer(null)).toBeNull();
    expect(InstanceCapacityUtil.parseAnswer({ results: "no" })).toBeNull();
    expect(
      InstanceCapacityUtil.parseAnswer({
        results: [
          { check: "disk", state: "healthy", setting: "workers" },
          { check: "valkey-memory", state: "on-fire", setting: "workers" },
          {
            check: "postgres-connections",
            state: "healthy",
            setting: "pgbouncer",
            postgres: { inUse: "10", max: 100 },
          },
        ],
        checkedAt: 42,
      }),
    ).toEqual({
      results: [
        {
          check: InstanceCapacityCheck.PostgresConnections,
          state: InstanceCapacityState.Healthy,
          setting: InstanceCapacitySetting.PgBouncer,
        },
      ],
      checkedAt: "",
    });
  });

  test("the log row's share and line", () => {
    expect(InstanceCapacityUtil.getObservedPercent(postgresAt(85, false))).toBe(
      85,
    );
    expect(
      InstanceCapacityUtil.getObservedPercent(queueWaiting(11 * MINUTE, false)),
    ).toBeUndefined();
    // PostgreSQL's disk (#12766) is near its limit from 80% too.
    expect(
      INSTANCE_CAPACITY_CHECKS.map((check: InstanceCapacityCheck) => {
        return InstanceCapacityUtil.getNearLimitPercent(check);
      }),
    ).toEqual([70, undefined, 80, 80, 80, 10]);

    // ClickHouse's disk: its fullest disk's share, against its own line.
    const disk: InstanceCapacityResult = clickhouseDiskAt(83, false, 82);

    expect(InstanceCapacityUtil.getObservedPercent(disk)).toBe(83);
    expect(
      InstanceCapacityUtil.getNearLimitPercent(
        InstanceCapacityCheck.ClickhouseDisk,
        disk,
      ),
    ).toBe(82);
  });

  test("ClickHouse's disk survives the round trip, and a garbled one is left out", () => {
    const disk: InstanceCapacityResult = clickhouseDiskAt(83, false, 82);

    expect(
      InstanceCapacityUtil.parseResult(JSON.parse(JSON.stringify(disk))),
    ).toEqual(disk);
    expect(
      InstanceCapacityUtil.parseResult({
        ...JSON.parse(JSON.stringify(disk)),
        nearLimitPercent: 400,
        clickhouseDisk: { host: "x", usedBytes: "1", totalBytes: 10 },
      }),
    ).toEqual({
      check: InstanceCapacityCheck.ClickhouseDisk,
      state: InstanceCapacityState.NearLimit,
      setting: InstanceCapacitySetting.ClickhouseDisk,
    });
  });
});
