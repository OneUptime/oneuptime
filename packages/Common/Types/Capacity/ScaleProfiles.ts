/*
 * THE HELM CHART'S SCALE PROFILES, AS THE CAPACITY PLAN READS THEM (#12915).
 *
 * `scale: small`, `medium`, `large` and `petabyte` size a Helm install
 * (HelmChart/Public/oneuptime/charts/oneuptime-partials/templates/_scale-profiles.tpl), and both
 * sizing pages' starting tiers say which to run for the telemetry a day
 * (HelmChart/Public/oneuptime/docs/sizing.md, and the product's
 * installation/sizing.md). OneUptime Health > Capacity > Plan compares what
 * a server measured with them, on Docker Compose too, where there is no
 * chart to read, so the few figures it needs are here:
 *
 *   - the telemetry a day, before compression, each profile is the starting
 *     tier for: the "Up to" of its rows in the starting tiers;
 *   - the ClickHouse volume it gives a new install, on each of its shards;
 *   - how Docker Compose runs it: the scale overlay's tiers, each with the
 *     replicas the profile gives it, or not at all past medium, which one
 *     server does not run;
 *   - the figures a day of telemetry is turned into ClickHouse disk with
 *     (oneuptime.scale.telemetryStorage).
 *
 * Tests/Ops/CapacityPlan.test.js holds each to the chart
 * (Scripts/Install/HelmScaleProfiles.js) and to both pages' tables, so a
 * profile or a tier changed there fails until it is changed here too.
 *
 * Pure, with no Node or browser APIs and no imports, so that test can load
 * it on its own.
 */

export enum ScaleProfileName {
  Small = "small",
  Medium = "medium",
  Large = "large",
  Petabyte = "petabyte",
}

// The profiles, smallest first, as the chart's scale value names them.
export const SCALE_PROFILE_NAMES: ReadonlyArray<ScaleProfileName> = [
  ScaleProfileName.Small,
  ScaleProfileName.Medium,
  ScaleProfileName.Large,
  ScaleProfileName.Petabyte,
];

// One of the scale overlay's tiers, as docker-compose.scale.yml names it.
export interface ScaleProfileComposeTier {
  // Its service, and the Compose profile that starts it.
  service: string;
  // The config.env setting that sets its replicas; null for one it does not.
  replicasSetting: string | null;
  // The replicas the profile gives it.
  replicas: number | null;
}

export interface ScaleProfile {
  name: ScaleProfileName;
  /*
   * The telemetry a day, before compression, in GB, the profile is the
   * starting tier for: the largest "Up to" of its rows.
   */
  telemetryUpToGbPerDay: number;
  // The ClickHouse volume it gives a new install, on each shard.
  clickhouseVolume: string;
  clickhouseShards: number;
  /*
   * Docker Compose: the scale overlay's tiers it runs apart, none for
   * small. Null where one server does not run it: Docker Compose goes up
   * to medium.
   */
  composeTiers: ReadonlyArray<ScaleProfileComposeTier> | null;
}

export const SCALE_PROFILES: ReadonlyArray<ScaleProfile> = [
  {
    name: ScaleProfileName.Small,
    telemetryUpToGbPerDay: 7,
    clickhouseVolume: "50Gi",
    clickhouseShards: 1,
    composeTiers: [],
  },
  {
    name: ScaleProfileName.Medium,
    telemetryUpToGbPerDay: 30,
    clickhouseVolume: "200Gi",
    clickhouseShards: 1,
    composeTiers: [
      { service: "worker", replicasSetting: "WORKER_REPLICAS", replicas: 2 },
      {
        service: "critical-worker",
        replicasSetting: "CRITICAL_WORKER_REPLICAS",
        replicas: 2,
      },
      {
        service: "telemetry-writer",
        replicasSetting: "TELEMETRY_WRITER_REPLICAS",
        replicas: 2,
      },
      { service: "pgbouncer", replicasSetting: null, replicas: null },
    ],
  },
  {
    name: ScaleProfileName.Large,
    telemetryUpToGbPerDay: 100,
    clickhouseVolume: "1Ti",
    clickhouseShards: 2,
    composeTiers: null,
  },
  {
    name: ScaleProfileName.Petabyte,
    telemetryUpToGbPerDay: 400,
    clickhouseVolume: "4Ti",
    clickhouseShards: 4,
    composeTiers: null,
  },
];

/*
 * What a day of telemetry takes on ClickHouse's disk, as the sizing pages
 * work it out: GB a day / compression x (days kept + 1) x headroom. The day
 * more is on disk before each midnight's deletion; retentionDays is what a
 * project keeps telemetry for when nothing else is set.
 */
export const TELEMETRY_STORAGE: Readonly<{
  compression: number;
  retentionDays: number;
  headroom: number;
}> = {
  compression: 3,
  retentionDays: 15,
  headroom: 1.3,
};

export function getScaleProfile(name: ScaleProfileName): ScaleProfile {
  return SCALE_PROFILES.find((profile: ScaleProfile): boolean => {
    return profile.name === name;
  }) as ScaleProfile;
}

// A profile's name read strictly ("Medium " reads medium); null for none.
export function readScaleProfileName(value: unknown): ScaleProfileName | null {
  const name: string =
    typeof value === "string" ? value.trim().toLowerCase() : "";

  return (
    SCALE_PROFILE_NAMES.find((profile: ScaleProfileName): boolean => {
      return profile === name;
    }) || null
  );
}

// Where a profile stands among them, smallest 0; -1 for none.
export function getScaleProfileRank(name: ScaleProfileName | null): number {
  return name ? SCALE_PROFILE_NAMES.indexOf(name) : -1;
}

// The profile after this one; small after none, and null after petabyte.
export function getNextScaleProfile(
  name: ScaleProfileName | null,
): ScaleProfileName | null {
  return SCALE_PROFILE_NAMES[getScaleProfileRank(name) + 1] || null;
}

/*
 * The smallest profile that is the starting tier for this much telemetry a
 * day, as the starting tiers' table reads; null past the largest.
 */
export function getScaleProfileForTelemetry(
  gbPerDay: number,
): ScaleProfileName | null {
  const profile: ScaleProfile | undefined = SCALE_PROFILES.find(
    (each: ScaleProfile): boolean => {
      return gbPerDay <= each.telemetryUpToGbPerDay;
    },
  );

  return profile ? profile.name : null;
}
