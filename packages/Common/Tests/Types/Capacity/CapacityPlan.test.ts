import { describe, expect, test } from "@jest/globals";
import CapacityPlanUtil, {
  CAPACITY_PLAN_CHANGE_WORDS,
  CAPACITY_PLAN_NEXT,
  CapacityPlan,
  CapacityPlanChange,
  CapacityPlanChangeKind,
  CapacityPlanFacts,
  CapacityPlanFit,
  CapacityPlanFitRow,
  CapacityPlanHelmInstall,
  CapacityPlanInstall,
  CapacityPlanReason,
  CapacityPlanSteadyStateBasis,
  CapacityPlanTelemetryFacts,
  CapacityPlanWords,
  getCapacityPlanWindow,
  toCapacityPlanDay,
} from "../../../Types/Capacity/CapacityPlan";
import {
  ALTINITY_CLICKHOUSE_VOLUME_SETTING,
  CLICKHOUSE_VOLUME_SETTING,
  STOCK_COMPOSE_INSTALL,
  VOLUME_FILE_SYSTEM_SHARE,
  readQuantityBytes,
} from "../../../Types/Capacity/CapacityPlanChange";
import { DAY_IN_MS } from "../../../Types/Capacity/GrowthForecast";
import { ScaleProfileName } from "../../../Types/Capacity/ScaleProfiles";
import InstanceCapacityUtil, {
  INSTANCE_CAPACITY_QUEUES,
  InstanceCapacityCheck,
  InstanceCapacityClickhouseDiskReading,
  InstanceCapacityFacts,
  InstanceCapacityResult,
  InstanceCapacityValkey,
} from "../../../Types/InstanceCapacity/InstanceCapacity";
import { InstanceCapacityForecastBasis } from "../../../Types/InstanceCapacity/InstanceCapacityForecast";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { Translator, createTranslator } from "../../../Types/Translator";

/*
 * ONEUPTIME HEALTH > CAPACITY > PLAN (#12915): which scale profile fits what
 * the server measured - the telemetry a day against the starting tiers,
 * what ClickHouse's disk settles at against its size, and the capacity
 * checks - and the change that gets it there, ready to copy. What could not
 * be read is Unknown, never OK.
 */

const GB: number = 1000 * 1000 * 1000;
const GIB: number = 1024 * 1024 * 1024;
const NOW: Date = new Date(Date.UTC(2026, 11, 6, 9, 30, 0));
const ENGLISH: Translator = createTranslator(undefined, "en");
const NBSP: string = " ";

// `days` complete days of `perDay` GB, each kept `retention` days.
const telemetryAt: (
  perDay: number,
  options?: { retention?: number; days?: number; busiest?: number },
) => CapacityPlanTelemetryFacts = (
  perDay: number,
  options: { retention?: number; days?: number; busiest?: number } = {},
): CapacityPlanTelemetryFacts => {
  const days: number = options.days ?? 30;
  const retention: number = options.retention ?? 15;
  const end: Date = getCapacityPlanWindow(NOW).end;
  const dailyGb: Array<{ day: string; gb: number }> = [];

  for (let index: number = days; index >= 1; index--) {
    dailyGb.push({
      day: toCapacityPlanDay(new Date(end.getTime() - index * DAY_IN_MS)),
      gb: perDay,
    });
  }

  if (options.busiest !== undefined) {
    dailyGb[0]!.gb = options.busiest;
  }

  const totalGb: number = dailyGb.reduce(
    (total: number, day: { gb: number }): number => {
      return total + day.gb;
    },
    0,
  );

  return {
    startDay: dailyGb[0]!.day,
    endDay: dailyGb[dailyGb.length - 1]!.day,
    days: days,
    dailyGb: dailyGb,
    gbDaysOnDisk: totalGb * (retention + 1),
  };
};

// The capacity checks with every limit far from its own.
const capacityFacts: (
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
    clickhouseDisks: [
      {
        host: "clickhouse-0",
        diskName: "default",
        usedBytes: 20 * GB,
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

const limitsOf: (
  overrides?: Partial<InstanceCapacityFacts>,
) => Array<InstanceCapacityResult> = (
  overrides: Partial<InstanceCapacityFacts> = {},
): Array<InstanceCapacityResult> => {
  return InstanceCapacityUtil.evaluate({ facts: capacityFacts(overrides) });
};

const helmInstall: (
  overrides?: Partial<CapacityPlanHelmInstall>,
) => CapacityPlanInstall = (
  overrides: Partial<CapacityPlanHelmInstall> = {},
): CapacityPlanInstall => {
  return {
    kind: ServerInstallKind.Kubernetes,
    helm: {
      scale: "small",
      profile: ScaleProfileName.Small,
      release: "oneuptime",
      namespace: "oneuptime",
      chartVersion: "9.1.0",
      clickhouseVolumeSetting: CLICKHOUSE_VOLUME_SETTING,
      clickhouseVolumeSize: "50Gi",
      clickhouseShards: 1,
      ...overrides,
    },
    compose: null,
  };
};

const composeInstall: (
  overrides?: Partial<typeof STOCK_COMPOSE_INSTALL>,
) => CapacityPlanInstall = (
  overrides: Partial<typeof STOCK_COMPOSE_INSTALL> = {},
): CapacityPlanInstall => {
  return {
    kind: ServerInstallKind.DockerCompose,
    helm: null,
    compose: { ...STOCK_COMPOSE_INSTALL, ...overrides },
  };
};

const MEDIUM_ON_COMPOSE: Partial<typeof STOCK_COMPOSE_INSTALL> = {
  composeFile: "docker-compose.yml:docker-compose.scale.yml",
  composeProfiles: "worker,critical-worker,telemetry-writer,pgbouncer",
  hasScaleOverlay: true,
  tiersHandedWork: [
    "worker",
    "critical-worker",
    "telemetry-writer",
    "pgbouncer",
  ],
};

const factsOf: (overrides: Partial<CapacityPlanFacts>) => CapacityPlanFacts = (
  overrides: Partial<CapacityPlanFacts>,
): CapacityPlanFacts => {
  return {
    now: NOW,
    telemetry: telemetryAt(3),
    clickhouseDisks: null,
    limits: limitsOf(),
    monitors: 120,
    probes: { total: 2, connected: 2 },
    install: helmInstall(),
    ...overrides,
  };
};

// A disk of `totalGb` whose partitions say it settles at `settlesGb`.
const diskSettlingAt: (data: {
  host: string;
  totalGb: number;
  settlesGb: number;
  basis?: InstanceCapacityForecastBasis;
}) => InstanceCapacityClickhouseDiskReading = (data: {
  host: string;
  totalGb: number;
  settlesGb: number;
  basis?: InstanceCapacityForecastBasis;
}): InstanceCapacityClickhouseDiskReading => {
  return {
    host: data.host,
    diskName: "default",
    usedBytes: (data.settlesGb / 2) * GB,
    totalBytes: data.totalGb * GB,
    forecast: {
      state: "not-growing",
      perDay: GB,
      basis: data.basis ?? InstanceCapacityForecastBasis.Partitions,
      settlesAt: data.settlesGb * GB,
    },
  };
};

const rowOf: (
  plan: CapacityPlan,
  resource: string,
) => CapacityPlanFitRow | undefined = (
  plan: CapacityPlan,
  resource: string,
): CapacityPlanFitRow | undefined => {
  return plan.fits.find((row: CapacityPlanFitRow): boolean => {
    return row.resource === resource;
  });
};

const wordsOf: (plan: CapacityPlan) => CapacityPlanWords = (
  plan: CapacityPlan,
): CapacityPlanWords => {
  return CapacityPlanUtil.getWords({
    plan: plan,
    translator: ENGLISH,
    formatDay: (day: string): string => {
      return day;
    },
  });
};

describe("20 GB of telemetry a day, kept 15 days, on ClickHouse's 50Gi volume", () => {
  const plan: CapacityPlan = CapacityPlanUtil.plan(
    factsOf({ telemetry: telemetryAt(20) }),
  );

  test("the disk is too small: its data settles at 20 GB a day ÷ 3, times 16 days", () => {
    expect(plan.disk).not.toBeNull();
    expect(plan.disk!.basis).toBe(CapacityPlanSteadyStateBasis.Formula);
    expect(plan.disk!.steadyStateBytes).toBeCloseTo((20 / 3) * 16 * GIB, 0);
    expect(plan.disk!.totalBytes).toBe(50 * GIB);
    expect(rowOf(plan, InstanceCapacityCheck.ClickhouseDisk)!.fit).toBe(
      CapacityPlanFit.Over,
    );
  });

  test("the size to set holds half again what it settles at", () => {
    const setTo: number = readQuantityBytes(plan.disk!.setTo)!;

    expect(plan.disk!.setTo).toBe("170Gi");
    expect(setTo * VOLUME_FILE_SYSTEM_SHARE).toBeGreaterThanOrEqual(
      1.5 * plan.disk!.steadyStateBytes,
    );
    // And no more than a step of 10Gi above it.
    expect(setTo - 10 * GIB).toBeLessThan(
      (1.5 * plan.disk!.steadyStateBytes) / VOLUME_FILE_SYSTEM_SHARE,
    );
  });

  test("the next profile is medium, the starting tier for up to 30 GB a day", () => {
    expect(plan.current).toBe(ScaleProfileName.Small);
    expect(plan.recommended).toBe(ScaleProfileName.Medium);
    expect(plan.reason).toBe(CapacityPlanReason.Telemetry);
    expect(rowOf(plan, "telemetry")!.fit).toBe(CapacityPlanFit.Over);
  });

  test("one helm upgrade sets both, keeping the release's values and chart version", () => {
    expect(plan.changes).toEqual([
      {
        kind: CapacityPlanChangeKind.HelmUpgrade,
        code: [
          "helm upgrade oneuptime oneuptime/oneuptime --namespace oneuptime --version 9.1.0 \\",
          "  --reset-then-reuse-values \\",
          "  --set scale=medium \\",
          "  --set clickhouse.persistence.size=170Gi",
        ].join("\n"),
      },
    ]);
  });

  test("says so, what it measured, and over which days", () => {
    const words: CapacityPlanWords = wordsOf(plan);

    expect(words.next).toBe(
      `Move to medium: it is the starting tier for up to 30${NBSP}GB of telemetry a day, and this server took 20${NBSP}GB.`,
    );
    expect(words.changes[0]!.lead).toBe(CAPACITY_PLAN_CHANGE_WORDS.helmUpgrade);
    expect(
      words.fits.find((row: { resource: string }): boolean => {
        return row.resource === InstanceCapacityCheck.ClickhouseDisk;
      })!.sentence,
    ).toBe(
      `The disk is too small: it holds 54${NBSP}GB, and its data settles at 115${NBSP}GB. Half again as much is 172${NBSP}GB.`,
    );
    expect(words.measured).toEqual([
      `Telemetry: 20${NBSP}GB a day on average over the 30 days from 2026-11-06 to 2026-12-05, and 20${NBSP}GB on the busiest day.`,
      "It is kept for 15 days on average, each project's by its own retention.",
      `ClickHouse's disk settles at about 115${NBSP}GB by the sizing formula: the telemetry a day ÷ 3, times the days it is kept plus one. Its own partitions say once they hold three days.`,
      "120 monitors with active monitoring, and 2 probes, 2 of them connected.",
      "Installed with the Helm chart, at scale: small.",
    ]);
  });
});

describe("what ClickHouse's disk settles at", () => {
  test("is read from its partitions where they say, on the disk that comes nearest its size", () => {
    const plan: CapacityPlan = CapacityPlanUtil.plan(
      factsOf({
        clickhouseDisks: [
          diskSettlingAt({ host: "a", totalGb: 100, settlesGb: 50 }),
          diskSettlingAt({ host: "b", totalGb: 100, settlesGb: 70 }),
          // Not from its partitions: left out.
          diskSettlingAt({
            host: "c",
            totalGb: 100,
            settlesGb: 99,
            basis: InstanceCapacityForecastBasis.Samples,
          }),
        ],
      }),
    );

    expect(plan.disk).toEqual({
      steadyStateBytes: 70 * GB,
      basis: CapacityPlanSteadyStateBasis.Partitions,
      totalBytes: 100 * GB,
      neededBytes: 105 * GB,
      // 105 GB over the file system's share is 100.8 GiB: 110Gi.
      setTo: "110Gi",
    });
    // Holds 1.3 times what it settles at, not 1.5: tight.
    expect(rowOf(plan, InstanceCapacityCheck.ClickhouseDisk)!.fit).toBe(
      CapacityPlanFit.Tight,
    );
  });

  test("a disk with room for half again as much is OK, and nothing grows", () => {
    const plan: CapacityPlan = CapacityPlanUtil.plan(
      factsOf({
        clickhouseDisks: [
          diskSettlingAt({ host: "a", totalGb: 100, settlesGb: 60 }),
        ],
      }),
    );

    expect(rowOf(plan, InstanceCapacityCheck.ClickhouseDisk)!.fit).toBe(
      CapacityPlanFit.Ok,
    );
    expect(plan.disk!.setTo).toBeNull();
    expect(plan.changes).toEqual([]);
    expect(wordsOf(plan).next).toBe(
      "small fits what this server measured: nothing to change.",
    );
  });

  test("by the formula, the data spreads over ClickHouse's shards", () => {
    const plan: CapacityPlan = CapacityPlanUtil.plan(
      factsOf({
        telemetry: telemetryAt(90),
        install: helmInstall({
          scale: "large",
          profile: ScaleProfileName.Large,
          clickhouseVolumeSetting: ALTINITY_CLICKHOUSE_VOLUME_SETTING,
          clickhouseVolumeSize: "200Gi",
          clickhouseShards: 2,
        }),
      }),
    );

    expect(plan.disk!.steadyStateBytes).toBeCloseTo(
      ((90 / 3) * 16 * GIB) / 2,
      0,
    );
    expect(plan.recommended).toBe(ScaleProfileName.Large);
    expect(plan.changes[0]!.code).toContain(
      "--set clickhouseOperator.altinity.persistence.size=",
    );
    expect(plan.changes[0]!.code).not.toContain("--set scale=");
  });
});

describe("the telemetry a day, against the profile that runs", () => {
  const fitOf: (perDay: number, busiest?: number) => CapacityPlanFit = (
    perDay: number,
    busiest?: number,
  ): CapacityPlanFit => {
    return CapacityPlanUtil.getTelemetryFit({
      telemetry: CapacityPlanUtil.getTelemetry(
        telemetryAt(perDay, busiest === undefined ? {} : { busiest }),
      ),
      profile: ScaleProfileName.Small,
    });
  };

  test("is OK up to four fifths of what it is the starting tier for", () => {
    expect(fitOf(5)).toBe(CapacityPlanFit.Ok);
  });

  test("is tight past four fifths, or once its busiest day was past it", () => {
    expect(fitOf(6)).toBe(CapacityPlanFit.Tight);
    expect(fitOf(5, 8)).toBe(CapacityPlanFit.Tight);
  });

  test("is over past it", () => {
    expect(fitOf(8)).toBe(CapacityPlanFit.Over);
  });

  test("counts the days the counts span, so a day of nothing still counts", () => {
    const telemetry: CapacityPlanTelemetryFacts = telemetryAt(10, {
      days: 10,
    });

    expect(
      CapacityPlanUtil.getTelemetry({
        ...telemetry,
        // A day in the middle with nothing counted.
        dailyGb: telemetry.dailyGb.slice(1),
      }).perDayGb,
    ).toBe(9);
  });
});

describe("the capacity checks", () => {
  test("one that is near its limit asks for the next profile", () => {
    const plan: CapacityPlan = CapacityPlanUtil.plan(
      factsOf({ limits: limitsOf({ postgres: { inUse: 85, max: 100 } }) }),
    );

    expect(rowOf(plan, InstanceCapacityCheck.PostgresConnections)!.fit).toBe(
      CapacityPlanFit.Tight,
    );
    expect(plan.recommended).toBe(ScaleProfileName.Medium);
    expect(plan.reason).toBe(CapacityPlanReason.Limits);
    expect(wordsOf(plan).next).toBe(
      "Move to medium: the resources below that are tight or over need the room it gives.",
    );
  });

  test("on the largest profile, the plan says which settings give them room instead", () => {
    const plan: CapacityPlan = CapacityPlanUtil.plan(
      factsOf({
        telemetry: telemetryAt(200),
        limits: limitsOf({ postgres: { inUse: 85, max: 100 } }),
        install: helmInstall({
          scale: "petabyte",
          profile: ScaleProfileName.Petabyte,
          clickhouseVolumeSize: "4Ti",
          clickhouseShards: 4,
        }),
      }),
    );

    expect(plan.recommended).toBe(ScaleProfileName.Petabyte);
    expect(plan.reason).toBe(CapacityPlanReason.Fits);
    expect(plan.changes).toEqual([]);
    expect(wordsOf(plan).next).toBe(
      "petabyte is the largest profile: the resources below that are tight or over need the setting Limits names for each.",
    );
  });

  test("the plan leaves out a check with nothing to measure", () => {
    const plan: CapacityPlan = CapacityPlanUtil.plan(
      factsOf({ limits: limitsOf({ probes: [], hasGlobalProbes: false }) }),
    );

    expect(rowOf(plan, InstanceCapacityCheck.ProbeBacklog)).toBeUndefined();
  });

  /*
   * A profile sizes a new volume only, so PostgreSQL's disk (#12766), like
   * ClickHouse's, grows where it is: the Limits card names the setting.
   */
  test("PostgreSQL's disk near its limit is shown, and asks for no profile", () => {
    const plan: CapacityPlan = CapacityPlanUtil.plan(
      factsOf({
        limits: limitsOf({
          postgresDisk: { totalBytes: 100 * GB, usedBytes: 85 * GB },
        }),
      }),
    );

    expect(rowOf(plan, InstanceCapacityCheck.PostgresDisk)!.fit).toBe(
      CapacityPlanFit.Tight,
    );
    expect(plan.recommended).toBe(ScaleProfileName.Small);
    expect(plan.reason).toBe(CapacityPlanReason.Fits);
    expect(plan.changes).toEqual([]);
  });
});

describe("the Helm chart", () => {
  test("with no profile, its stock defaults: the plan names the starting tier", () => {
    const plan: CapacityPlan = CapacityPlanUtil.plan(
      factsOf({
        telemetry: telemetryAt(2),
        install: helmInstall({
          scale: "",
          profile: null,
          clickhouseVolumeSize: "25Gi",
        }),
      }),
    );

    expect(plan.recommended).toBe(ScaleProfileName.Small);
    expect(plan.reason).toBe(CapacityPlanReason.StockDefaults);
    expect(plan.changes[0]!.code).toContain("--set scale=small");
    expect(wordsOf(plan).next).toBe(
      `Move to small: the chart's stock defaults are not sized for production, and small is the starting tier for up to 7${NBSP}GB of telemetry a day.`,
    );
    expect(wordsOf(plan).measured).toContain(
      "Installed with the Helm chart, with no scale profile: the chart's stock defaults.",
    );
  });

  test("on auto, the plan reads the profile auto chose", () => {
    const plan: CapacityPlan = CapacityPlanUtil.plan(
      factsOf({
        install: helmInstall({
          scale: "auto",
          profile: ScaleProfileName.Small,
        }),
      }),
    );

    expect(plan.current).toBe(ScaleProfileName.Small);
    expect(wordsOf(plan).measured).toContain(
      "Installed with the Helm chart, at scale: auto, which chose small.",
    );
  });

  test("that did not say which profile runs: the plan names the one that fits, with placeholders for the release", () => {
    const plan: CapacityPlan = CapacityPlanUtil.plan(
      factsOf({
        telemetry: telemetryAt(12),
        install: {
          kind: ServerInstallKind.Kubernetes,
          helm: null,
          compose: null,
        },
      }),
    );

    expect(plan.isCurrentKnown).toBe(false);
    expect(plan.recommended).toBe(ScaleProfileName.Medium);
    expect(plan.reason).toBe(CapacityPlanReason.CurrentUnknown);
    // Measured against the tier that fits, not small, which medium is past.
    expect(plan.telemetryProfile).toBe(ScaleProfileName.Medium);
    expect(rowOf(plan, "telemetry")!.fit).toBe(CapacityPlanFit.Ok);
    expect(plan.changes[0]!.code).toBe(
      [
        "helm upgrade <release> oneuptime/oneuptime --namespace <namespace> --version <chart-version> \\",
        "  --reset-then-reuse-values \\",
        "  --set scale=medium",
      ].join("\n"),
    );
    expect(wordsOf(plan).changes[0]!.lead).toBe(
      CAPACITY_PLAN_CHANGE_WORDS.helmPlaceholders,
    );
  });

  test("with a ClickHouse it does not run, the disk grows where it runs", () => {
    const plan: CapacityPlan = CapacityPlanUtil.plan(
      factsOf({
        clickhouseDisks: [
          diskSettlingAt({ host: "a", totalGb: 100, settlesGb: 90 }),
        ],
        install: helmInstall({
          clickhouseVolumeSetting: null,
          clickhouseVolumeSize: null,
        }),
      }),
    );

    expect(plan.changes).toEqual([
      {
        kind: CapacityPlanChangeKind.GrowDisk,
        code: null,
        size: "130Gi",
        isExternalClickhouse: true,
      },
    ]);
    expect(wordsOf(plan).changes[0]!.lead).toBe(
      "Grow the disk of your ClickHouse, which the chart does not run, to at least 130Gi.",
    );
  });

  test("past the largest profile's tier, the plan names petabyte and the sizing guide", () => {
    const plan: CapacityPlan = CapacityPlanUtil.plan(
      factsOf({ telemetry: telemetryAt(500) }),
    );

    expect(plan.recommended).toBe(ScaleProfileName.Petabyte);
    expect(plan.isPastLargest).toBe(true);
    expect(wordsOf(plan).next).toContain(
      `This server took 500${NBSP}GB of telemetry a day, past the 400${NBSP}GB that petabyte, the largest profile, is the starting tier for: size this server from the sizing guide.`,
    );
  });
});

describe("Docker Compose", () => {
  test("runs small without the scale overlay's tiers, and moves to medium with config.env lines and npm start", () => {
    const plan: CapacityPlan = CapacityPlanUtil.plan(
      factsOf({ telemetry: telemetryAt(12), install: composeInstall() }),
    );
    const words: CapacityPlanWords = wordsOf(plan);

    expect(plan.current).toBe(ScaleProfileName.Small);
    expect(plan.recommended).toBe(ScaleProfileName.Medium);
    expect(plan.changes).toHaveLength(1);
    expect(plan.changes[0]!.kind).toBe(CapacityPlanChangeKind.ConfigEnv);
    expect(plan.changes[0]!.code).toContain(
      "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml",
    );
    expect(words.changes[0]).toEqual({
      lead: "Set these in config.env:",
      code: plan.changes[0]!.code,
      then: "Then run, in the oneuptime folder:",
      thenCode: "npm start",
    });
    expect(words.measured).toContain(
      "Installed with Docker Compose, as the small profile runs it: without the scale overlay's tiers.",
    );
  });

  test("runs medium once the overlay's tiers have their work", () => {
    expect(
      CapacityPlanUtil.getComposeProfile({
        ...STOCK_COMPOSE_INSTALL,
        ...MEDIUM_ON_COMPOSE,
      }),
    ).toBe(ScaleProfileName.Medium);
    // A tier left out is still small.
    expect(
      CapacityPlanUtil.getComposeProfile({
        ...STOCK_COMPOSE_INSTALL,
        ...MEDIUM_ON_COMPOSE,
        tiersHandedWork: ["worker", "telemetry-writer"],
      }),
    ).toBe(ScaleProfileName.Small);
  });

  test("past medium, the profile runs on Kubernetes only", () => {
    const plan: CapacityPlan = CapacityPlanUtil.plan(
      factsOf({
        telemetry: telemetryAt(40),
        install: composeInstall(MEDIUM_ON_COMPOSE),
      }),
    );

    expect(plan.recommended).toBe(ScaleProfileName.Large);
    expect(plan.changes).toEqual([
      { kind: CapacityPlanChangeKind.KubernetesOnly, code: null },
    ]);
    expect(wordsOf(plan).next).toContain(
      "large runs on Kubernetes only: Docker Compose runs everything on one server, and goes up to medium.",
    );
  });

  test("a disk too small grows on the server Compose runs on", () => {
    const plan: CapacityPlan = CapacityPlanUtil.plan(
      factsOf({
        clickhouseDisks: [
          diskSettlingAt({ host: "a", totalGb: 100, settlesGb: 90 }),
        ],
        install: composeInstall(),
      }),
    );

    expect(plan.changes).toEqual([
      { kind: CapacityPlanChangeKind.GrowDisk, code: null, size: "130Gi" },
    ]);
    expect(wordsOf(plan).next).toBe(
      "small fits what this server measured. ClickHouse's disk needs to grow.",
    );
  });

  test("the quickstart runs one size", () => {
    const plan: CapacityPlan = CapacityPlanUtil.plan(
      factsOf({
        telemetry: telemetryAt(12),
        install: {
          kind: ServerInstallKind.DockerComposeQuickstart,
          helm: null,
          compose: null,
        },
      }),
    );

    expect(plan.changes).toEqual([
      { kind: CapacityPlanChangeKind.Quickstart, code: null },
    ]);
  });

  // The standalone quickstart has no config.env, npm script or Helm chart (#13405).
  test("the quickstart's change names the installs that run more, never config.env, npm or Helm", () => {
    const words: CapacityPlanWords = wordsOf(
      CapacityPlanUtil.plan(
        factsOf({
          telemetry: telemetryAt(40),
          install: {
            kind: ServerInstallKind.DockerComposeQuickstart,
            helm: null,
            compose: null,
          },
        }),
      ),
    );

    expect(words.changes).toEqual([
      {
        lead: "The quickstart runs one size. For more, install OneUptime with the Docker Compose installer, which runs up to medium, or on Kubernetes, which runs every profile.",
        code: null,
        then: null,
        thenCode: null,
      },
    ]);

    for (const sentence of [
      words.next,
      ...words.changes.map(
        (change: CapacityPlanWords["changes"][number]): string => {
          return change.lead;
        },
      ),
      ...words.measured,
    ]) {
      expect(sentence).not.toMatch(
        /config\.env|\bnpm\b|\bHelm\b|\bhelm\b|kubectl/,
      );
    }
  });
});

describe("a server whose install could not be told", () => {
  test("gets the change for each install, each named", () => {
    const plan: CapacityPlan = CapacityPlanUtil.plan(
      factsOf({
        telemetry: telemetryAt(12),
        install: { kind: ServerInstallKind.Unknown, helm: null, compose: null },
      }),
    );
    const words: CapacityPlanWords = wordsOf(plan);

    expect(
      plan.changes.map((change: CapacityPlanChange): [string, boolean] => {
        return [change.kind, Boolean(change.isForEitherInstall)];
      }),
    ).toEqual([
      [CapacityPlanChangeKind.HelmUpgrade, true],
      [CapacityPlanChangeKind.ConfigEnv, true],
    ]);
    expect(words.changes[0]!.lead).toBe(
      `With the Helm chart: ${CAPACITY_PLAN_CHANGE_WORDS.helmPlaceholders}`,
    );
    expect(words.changes[1]!.lead).toBe(
      "With Docker Compose: Set these in config.env:",
    );
  });
});

describe("what could not be read is Unknown, never OK", () => {
  const plan: CapacityPlan = CapacityPlanUtil.plan(
    factsOf({
      telemetry: null,
      clickhouseDisks: null,
      limits: InstanceCapacityUtil.evaluate({
        facts: capacityFacts({
          valkey: [
            {
              instance: InstanceCapacityValkey.Valkey,
              usedBytes: null,
              maxBytes: null,
            },
          ],
          queues: [],
          postgres: null,
          clickhouseDisks: null,
          probes: null,
          hasGlobalProbes: null,
        }),
      }),
      monitors: null,
      probes: null,
    }),
  );

  test("the plan names no profile, and changes nothing", () => {
    expect(plan.recommended).toBeNull();
    expect(plan.reason).toBe(CapacityPlanReason.Unknown);
    expect(plan.changes).toEqual([]);
    expect(
      plan.fits.map((row: CapacityPlanFitRow): CapacityPlanFit => {
        return row.fit;
      }),
    ).not.toContain(CapacityPlanFit.Ok);
    expect(rowOf(plan, "telemetry")!.fit).toBe(CapacityPlanFit.Unknown);
    expect(rowOf(plan, InstanceCapacityCheck.ClickhouseDisk)!.fit).toBe(
      CapacityPlanFit.Unknown,
    );
  });

  test("and says what it could not read", () => {
    const words: CapacityPlanWords = wordsOf(plan);

    expect(words.next).toBe(CAPACITY_PLAN_NEXT.unknown);
    expect(words.measured).toEqual([
      "Telemetry: the daily usage counts could not be read.",
      "What ClickHouse's disk settles at could not be told.",
      "Installed with the Helm chart, at scale: small.",
    ]);
  });
});

describe("the plan as the API writes it", () => {
  test("reads back as it was", () => {
    const plans: Array<CapacityPlan> = [
      CapacityPlanUtil.plan(factsOf({ telemetry: telemetryAt(20) })),
      CapacityPlanUtil.plan(
        factsOf({
          telemetry: telemetryAt(12),
          install: {
            kind: ServerInstallKind.Unknown,
            helm: null,
            compose: null,
          },
        }),
      ),
      CapacityPlanUtil.plan(
        factsOf({
          clickhouseDisks: [
            diskSettlingAt({ host: "a", totalGb: 100, settlesGb: 90 }),
          ],
          install: composeInstall(MEDIUM_ON_COMPOSE),
        }),
      ),
    ];

    for (const plan of plans) {
      expect(CapacityPlanUtil.parse(JSON.parse(JSON.stringify(plan)))).toEqual(
        plan,
      );
    }
  });

  test("is null when it is not one, and drops a row or change it does not know", () => {
    const plan: CapacityPlan = CapacityPlanUtil.plan(
      factsOf({ telemetry: telemetryAt(20) }),
    );
    const written: Record<string, unknown> = JSON.parse(JSON.stringify(plan));

    expect(CapacityPlanUtil.parse(null)).toBeNull();
    expect(CapacityPlanUtil.parse({})).toBeNull();
    expect(
      CapacityPlanUtil.parse({
        ...written,
        fits: [{ resource: "telemetry", fit: "great" }],
        changes: [{ kind: "reinstall", code: "rm -rf /" }],
      }),
    ).toMatchObject({ fits: [], changes: [] });
  });
});

describe("the days a plan reads", () => {
  test("are the last 30 complete UTC days: today is still being sent", () => {
    const window: { start: Date; end: Date } = getCapacityPlanWindow(NOW);

    expect(window.end.toISOString()).toBe("2026-12-06T00:00:00.000Z");
    expect(window.start.toISOString()).toBe("2026-11-06T00:00:00.000Z");
  });
});
