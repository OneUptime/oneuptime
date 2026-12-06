import { describe, expect, test } from "@jest/globals";
import {
  ALTINITY_CLICKHOUSE_VOLUME_SETTING,
  CLICKHOUSE_VOLUME_SETTING,
  ComposeInstallFacts,
  STOCK_COMPOSE_INSTALL,
  getComposeLines,
  getHelmUpgradeCommand,
  getVolumeSizeFor,
  hasHelmPlaceholder,
  readQuantityBytes,
} from "../../../Types/Capacity/CapacityPlanChange";
import {
  SCALE_PROFILES,
  ScaleProfileName,
  getNextScaleProfile,
  getScaleProfileForTelemetry,
  getScaleProfileRank,
  readScaleProfileName,
} from "../../../Types/Capacity/ScaleProfiles";

/*
 * THE CHANGE OneUptime Health > Capacity > Plan PRINTS (#12915): a helm
 * upgrade that keeps the release's values and chart version, or the
 * config.env lines that run the next profile's tiers, merged with what
 * config.env already names. Tests/Ops/CapacityPlan.test.js renders the
 * commands with `helm template` and runs `npm run doctor` on the lines.
 */

const GIB: number = 1024 * 1024 * 1024;

const compose: (
  overrides: Partial<ComposeInstallFacts>,
) => ComposeInstallFacts = (
  overrides: Partial<ComposeInstallFacts>,
): ComposeInstallFacts => {
  return { ...STOCK_COMPOSE_INSTALL, ...overrides };
};

describe("the scale profiles", () => {
  test("go up in the order of the starting tiers, each for more telemetry a day than the last", () => {
    expect(
      SCALE_PROFILES.map((profile: { name: ScaleProfileName }): string => {
        return profile.name;
      }),
    ).toEqual(["small", "medium", "large", "petabyte"]);

    for (let index: number = 1; index < SCALE_PROFILES.length; index++) {
      expect(SCALE_PROFILES[index]!.telemetryUpToGbPerDay).toBeGreaterThan(
        SCALE_PROFILES[index - 1]!.telemetryUpToGbPerDay,
      );
    }
  });

  test("the starting tier for a day of telemetry is the smallest that takes it, and none past the largest", () => {
    expect(getScaleProfileForTelemetry(0)).toBe(ScaleProfileName.Small);
    expect(getScaleProfileForTelemetry(7)).toBe(ScaleProfileName.Small);
    expect(getScaleProfileForTelemetry(7.1)).toBe(ScaleProfileName.Medium);
    expect(getScaleProfileForTelemetry(100)).toBe(ScaleProfileName.Large);
    expect(getScaleProfileForTelemetry(400)).toBe(ScaleProfileName.Petabyte);
    expect(getScaleProfileForTelemetry(401)).toBeNull();
  });

  test("the next profile after none is small, and there is none after petabyte", () => {
    expect(getNextScaleProfile(null)).toBe(ScaleProfileName.Small);
    expect(getNextScaleProfile(ScaleProfileName.Medium)).toBe(
      ScaleProfileName.Large,
    );
    expect(getNextScaleProfile(ScaleProfileName.Petabyte)).toBeNull();
    expect(getScaleProfileRank(null)).toBe(-1);
  });

  test("a profile's name is read in any case, and nothing else is one", () => {
    expect(readScaleProfileName(" Medium ")).toBe(ScaleProfileName.Medium);
    expect(readScaleProfileName("auto")).toBeNull();
    expect(readScaleProfileName("")).toBeNull();
    expect(readScaleProfileName(3)).toBeNull();
  });
});

describe("a Kubernetes quantity of bytes", () => {
  test("is read in binary and decimal units, and as bytes without one", () => {
    expect(readQuantityBytes("50Gi")).toBe(50 * GIB);
    expect(readQuantityBytes("1Ti")).toBe(1024 * GIB);
    expect(readQuantityBytes("2G")).toBe(2 * 1000 * 1000 * 1000);
    expect(readQuantityBytes("1.5Gi")).toBe(1.5 * GIB);
    expect(readQuantityBytes("1024")).toBe(1024);
  });

  test("is null for anything else", () => {
    expect(readQuantityBytes("")).toBeNull();
    expect(readQuantityBytes(null)).toBeNull();
    expect(readQuantityBytes("fifty")).toBeNull();
    expect(readQuantityBytes("50 Gi")).toBeNull();
  });
});

describe("the size a volume is set to", () => {
  test("holds the bytes on the share of it the file system leaves, in steps of 10Gi", () => {
    // 100 GiB needs 103.1 GiB of volume: 110Gi.
    expect(getVolumeSizeFor({ bytes: 100 * GIB })).toBe("110Gi");
    expect(getVolumeSizeFor({ bytes: 9 * GIB })).toBe("10Gi");
  });

  test("in steps of 100Gi from 1000Gi", () => {
    expect(getVolumeSizeFor({ bytes: 1000 * GIB })).toBe("1100Gi");
    expect(getVolumeSizeFor({ bytes: 1200 * GIB })).toBe("1300Gi");
  });

  test("is always above the size the volume has: a volume grows, and cannot shrink", () => {
    expect(getVolumeSizeFor({ bytes: 10 * GIB, aboveBytes: 200 * GIB })).toBe(
      "210Gi",
    );
  });
});

describe("the helm upgrade", () => {
  test("keeps the release's values and chart version, one option a line", () => {
    expect(
      getHelmUpgradeCommand({
        release: "oneuptime",
        namespace: "monitoring",
        chartVersion: "9.1.0",
        scale: ScaleProfileName.Medium,
        clickhouseVolume: {
          setting: CLICKHOUSE_VOLUME_SETTING,
          size: "170Gi",
        },
      }),
    ).toBe(
      [
        "helm upgrade oneuptime oneuptime/oneuptime --namespace monitoring --version 9.1.0 \\",
        "  --reset-then-reuse-values \\",
        "  --set scale=medium \\",
        "  --set clickhouse.persistence.size=170Gi",
      ].join("\n"),
    );
  });

  test("names placeholders for what the server could not tell, and says so", () => {
    const command: string | null = getHelmUpgradeCommand({
      release: null,
      namespace: null,
      chartVersion: null,
      scale: null,
      clickhouseVolume: {
        setting: ALTINITY_CLICKHOUSE_VOLUME_SETTING,
        size: "300Gi",
      },
    });

    expect(command).toBe(
      [
        "helm upgrade <release> oneuptime/oneuptime --namespace <namespace> --version <chart-version> \\",
        "  --reset-then-reuse-values \\",
        "  --set clickhouseOperator.altinity.persistence.size=300Gi",
      ].join("\n"),
    );
    expect(hasHelmPlaceholder(command!)).toBe(true);
  });

  test("is none when it sets nothing", () => {
    expect(
      getHelmUpgradeCommand({
        release: "oneuptime",
        namespace: "oneuptime",
        chartVersion: "9.1.0",
        scale: null,
        clickhouseVolume: null,
      }),
    ).toBeNull();
  });
});

describe("the config.env lines that run medium on Docker Compose", () => {
  test("on a stock config.env: the scale overlay, the tiers' profiles, their settings and replicas", () => {
    expect(
      getComposeLines({
        compose: STOCK_COMPOSE_INSTALL,
        profile: ScaleProfileName.Medium,
      }),
    ).toEqual([
      "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml",
      "COMPOSE_PROFILES=worker,critical-worker,telemetry-writer,pgbouncer",
      "DISABLE_QUEUE_WORKERS=true",
      "WORKER_REPLICAS=2",
      "WORKER_QUEUES=-critical",
      "CRITICAL_WORKER_REPLICAS=2",
      "TELEMETRY_WRITER_URL=http://telemetry-writer:3002",
      "TELEMETRY_WRITER_REPLICAS=2",
      "DATABASE_HOST=pgbouncer",
      "DATABASE_PORT=6432",
    ]);
  });

  test("keep the files and profiles config.env names, and leave out the override npm start adds by itself", () => {
    expect(
      getComposeLines({
        compose: compose({
          composeFile:
            "docker-compose.yml:docker-compose.mine.yml:docker-compose.override.yml",
          composeProfiles: "clamav",
        }),
        profile: ScaleProfileName.Medium,
      })!.slice(0, 2),
    ).toEqual([
      "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml:docker-compose.mine.yml",
      "COMPOSE_PROFILES=clamav,worker,critical-worker,telemetry-writer,pgbouncer",
    ]);
  });

  test("write COMPOSE_FILE with the separator it was given", () => {
    expect(
      getComposeLines({
        compose: compose({
          composeFile: "docker-compose.yml;docker-compose.mine.yml",
          pathSeparator: ";",
        }),
        profile: ScaleProfileName.Medium,
      })![0],
    ).toBe(
      "COMPOSE_FILE=docker-compose.yml;docker-compose.scale.yml;docker-compose.mine.yml",
    );
  });

  test("turn the low-RAM overlay off: its limits are for a server of 4 to 8 GB", () => {
    expect(
      getComposeLines({
        compose: compose({
          composeFile: "docker-compose.yml:docker-compose.low-ram.yml",
        }),
        profile: ScaleProfileName.Medium,
      })!.slice(0, 2),
    ).toEqual([
      "ONEUPTIME_COMPOSE_OVERLAY=none",
      "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml",
    ]);
  });

  test("name only the tiers config.env does not hand work to yet: one that runs keeps its replicas", () => {
    expect(
      getComposeLines({
        compose: compose({
          composeFile: "docker-compose.yml:docker-compose.scale.yml",
          composeProfiles: "worker",
          hasScaleOverlay: true,
          tiersHandedWork: ["worker"],
        }),
        profile: ScaleProfileName.Medium,
      }),
    ).toEqual([
      "COMPOSE_PROFILES=worker,critical-worker,telemetry-writer,pgbouncer",
      "WORKER_QUEUES=-critical",
      "CRITICAL_WORKER_REPLICAS=2",
      "TELEMETRY_WRITER_URL=http://telemetry-writer:3002",
      "TELEMETRY_WRITER_REPLICAS=2",
      "DATABASE_HOST=pgbouncer",
      "DATABASE_PORT=6432",
    ]);
  });

  test("are none for large and petabyte, which run on Kubernetes only", () => {
    expect(
      getComposeLines({
        compose: STOCK_COMPOSE_INSTALL,
        profile: ScaleProfileName.Large,
      }),
    ).toBeNull();
    expect(
      getComposeLines({
        compose: STOCK_COMPOSE_INSTALL,
        profile: ScaleProfileName.Petabyte,
      }),
    ).toBeNull();
  });

  test("small runs on docker-compose.yml alone: nothing to add", () => {
    expect(
      getComposeLines({
        compose: STOCK_COMPOSE_INSTALL,
        profile: ScaleProfileName.Small,
      }),
    ).toEqual([]);
  });
});
