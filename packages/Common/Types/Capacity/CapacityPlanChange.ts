import {
  ScaleProfileComposeTier,
  ScaleProfileName,
  getScaleProfile,
} from "./ScaleProfiles";

/*
 * THE CHANGE OneUptime Health > Capacity > Plan PRINTS, READY TO COPY (#12915).
 *
 * On the Helm chart, one `helm upgrade` of the release with the chart
 * version it runs, so the upgrade changes the size alone and not OneUptime:
 *
 *   helm upgrade ou oneuptime/oneuptime --namespace oneuptime --version 8.1.0 \
 *     --reset-then-reuse-values \
 *     --set scale=medium \
 *     --set clickhouse.persistence.size=150Gi
 *
 * --reset-then-reuse-values keeps the values the release was installed
 * with, as the install notes' own scale command does (templates/_scale.tpl).
 *
 * On Docker Compose, the config.env lines that run the next profile's tiers
 * (docker-compose.scale.yml), then `npm start`: COMPOSE_FILE and
 * COMPOSE_PROFILES merged with what config.env already names, as npm
 * start's own suggestion merges them (Scripts/Install/ScaleTiers.js,
 * composeSettingsFor), and each tier's settings and replicas, only for the
 * tiers config.env does not hand work to yet.
 *
 * Tests/Ops/CapacityPlan.test.js renders every command this prints with
 * `helm template`, runs `npm run doctor` on the config.env lines, and holds
 * the merge to ScaleTiers.js's.
 *
 * Pure, with no Node or browser APIs; it imports the profiles alone, so
 * that test can load it on its own.
 */

// The chart as the install guides add its repository.
export const HELM_CHART_REFERENCE: string = "oneuptime/oneuptime";

// What a command names in their place when the server could not tell them.
export const HELM_PLACEHOLDERS: Readonly<{
  release: string;
  namespace: string;
  chartVersion: string;
}> = {
  release: "<release>",
  namespace: "<namespace>",
  chartVersion: "<chart-version>",
};

// The Helm values that size ClickHouse's volume: its own StatefulSet's, and each replica's on the Altinity operator.
export const CLICKHOUSE_VOLUME_SETTING: string = "clickhouse.persistence.size";
export const ALTINITY_CLICKHOUSE_VOLUME_SETTING: string =
  "clickhouseOperator.altinity.persistence.size";

export const BASE_COMPOSE_FILE: string = "docker-compose.yml";
export const SCALE_OVERLAY_FILE: string = "docker-compose.scale.yml";
export const LOW_RAM_OVERLAY_FILE: string = "docker-compose.low-ram.yml";

/*
 * Compose's override names. npm start adds the one it finds after the
 * files COMPOSE_FILE names (Scripts/Install/ComposeFiles.js), so a line
 * never names one: named, a deleted override would stop every Compose
 * command.
 */
const OVERRIDE_FILES: ReadonlyArray<string> = [
  "compose.override.yml",
  "compose.override.yaml",
  "docker-compose.override.yml",
  "docker-compose.override.yaml",
];

/*
 * The settings that hand each of the scale overlay's tiers its work, as
 * docker-compose.scale.yml's header and the Docker Compose guide give them.
 */
const TIER_SETTINGS: Readonly<Record<string, ReadonlyArray<string>>> = {
  worker: ["DISABLE_QUEUE_WORKERS=true"],
  "critical-worker": ["WORKER_QUEUES=-critical"],
  "telemetry-writer": ["TELEMETRY_WRITER_URL=http://telemetry-writer:3002"],
  pgbouncer: ["DATABASE_HOST=pgbouncer", "DATABASE_PORT=6432"],
};

// The command npm start's Docker Compose install starts OneUptime again with.
export const COMPOSE_START_COMMAND: string = "npm start";

// How a Docker Compose server runs, as its app container was told (docker-compose.base.yml).
export interface ComposeInstallFacts {
  /*
   * COMPOSE_FILE, COMPOSE_PROFILES and COMPOSE_PATH_SEPARATOR as npm start
   * handed them to Compose; null when unset.
   */
  composeFile: string | null;
  composeProfiles: string | null;
  pathSeparator: string | null;
  // Whether docker-compose.scale.yml is among the files Compose read.
  hasScaleOverlay: boolean;
  /*
   * The overlay's tiers config.env hands work to (worker, critical-worker,
   * telemetry-writer, pgbouncer), as Scripts/Install/ScaleTiers.js reads
   * the settings.
   */
  tiersHandedWork: Array<string>;
}

// A stock config.env: no files named, no tier handed work.
export const STOCK_COMPOSE_INSTALL: ComposeInstallFacts = {
  composeFile: null,
  composeProfiles: null,
  pathSeparator: null,
  hasScaleOverlay: false,
  tiersHandedWork: [],
};

const GIB: number = 1024 * 1024 * 1024;

/*
 * The share of a volume its file system leaves to data: a few percent go
 * to the file system itself, so a 150Gi volume's disk holds about 146 GiB.
 */
export const VOLUME_FILE_SYSTEM_SHARE: number = 0.97;

const BINARY_UNITS: Readonly<Record<string, number>> = {
  Ki: 1,
  Mi: 2,
  Gi: 3,
  Ti: 4,
  Pi: 5,
  Ei: 6,
};
const DECIMAL_UNITS: Readonly<Record<string, number>> = {
  k: 1,
  M: 2,
  G: 3,
  T: 4,
  P: 5,
  E: 6,
};

const QUANTITY: RegExp =
  /^([0-9]+(?:\.[0-9]+)?)(Ki|Mi|Gi|Ti|Pi|Ei|k|M|G|T|P|E)?$/;

// A Kubernetes quantity of bytes ("50Gi", "1Ti", "2G"), in bytes; null when it is not one.
export function readQuantityBytes(
  quantity: string | null | undefined,
): number | null {
  const match: RegExpExecArray | null = QUANTITY.exec(
    String(quantity || "").trim(),
  );

  if (!match) {
    return null;
  }

  const amount: number = Number(match[1]);
  const unit: string | undefined = match[2];

  if (!unit) {
    return amount;
  }

  return BINARY_UNITS[unit] !== undefined
    ? amount * Math.pow(1024, BINARY_UNITS[unit] as number)
    : amount * Math.pow(1000, DECIMAL_UNITS[unit] as number);
}

/*
 * The size to set a volume to for its disk to hold `bytes`, as the starting
 * tiers write a size: whole Gi, rounded up to a step of 10Gi, and of 100Gi
 * from 1000Gi ("150Gi", "1300Gi"). Never at or below `aboveBytes`, the size
 * it has: a volume grows, and cannot shrink.
 */
export function getVolumeSizeFor(data: {
  bytes: number;
  aboveBytes?: number | null | undefined;
}): string {
  const wanted: number = Math.max(
    data.bytes / VOLUME_FILE_SYSTEM_SHARE,
    (data.aboveBytes || 0) + 1,
    1,
  );
  const gib: number = Math.ceil(wanted / GIB);
  const step: number = gib >= 1000 ? 100 : 10;

  return `${Math.ceil(gib / step) * step}Gi`;
}

export interface HelmUpgradeChange {
  // The release, its namespace and the chart version it runs; null: a placeholder.
  release: string | null;
  namespace: string | null;
  chartVersion: string | null;
  // The profile to set; null leaves it as it is.
  scale: ScaleProfileName | null;
  // ClickHouse's volume to set; null leaves it as it is.
  clickhouseVolume: { setting: string; size: string } | null;
}

/*
 * The helm upgrade that makes the change, one option a line; null when the
 * change sets nothing.
 */
export function getHelmUpgradeCommand(
  change: HelmUpgradeChange,
): string | null {
  const sets: Array<string> = [];

  if (change.scale) {
    sets.push(`--set scale=${change.scale}`);
  }

  if (change.clickhouseVolume) {
    sets.push(
      `--set ${change.clickhouseVolume.setting}=${change.clickhouseVolume.size}`,
    );
  }

  if (sets.length === 0) {
    return null;
  }

  return [
    `helm upgrade ${change.release || HELM_PLACEHOLDERS.release} ${HELM_CHART_REFERENCE} --namespace ${change.namespace || HELM_PLACEHOLDERS.namespace} --version ${change.chartVersion || HELM_PLACEHOLDERS.chartVersion}`,
    "--reset-then-reuse-values",
    ...sets,
  ].join(" \\\n  ");
}

// Whether a command names something the server could not tell.
export function hasHelmPlaceholder(command: string): boolean {
  return Object.values(HELM_PLACEHOLDERS).some(
    (placeholder: string): boolean => {
      return command.includes(placeholder);
    },
  );
}

const fileNameOf: (file: string) => string = (file: string): string => {
  return file.replace(/\\/g, "/").split("/").pop() || "";
};

const listOf: (value: string | null, separator: string) => Array<string> = (
  value: string | null,
  separator: string,
): Array<string> => {
  return String(value || "")
    .split(separator)
    .map((item: string): string => {
      return item.trim();
    })
    .filter(Boolean);
};

/*
 * The config.env lines that run `profile`'s tiers on this server, only what
 * changes; null when one server does not run the profile (past medium).
 *
 *   - ONEUPTIME_COMPOSE_OVERLAY=none, and the low-RAM overlay out of
 *     COMPOSE_FILE, where the server runs it: its limits are for a server
 *     of 4 to 8 GB.
 *   - COMPOSE_FILE with the scale overlay right after docker-compose.yml,
 *     so a file of the operator's after it keeps the last word, and the
 *     files it names kept.
 *   - COMPOSE_PROFILES with the tiers' profiles after the ones it lists,
 *     such as clamav.
 *   - Each tier's settings and replicas, for the tiers config.env does not
 *     hand work to yet: a tier that runs keeps its replicas.
 */
export function getComposeLines(data: {
  compose: ComposeInstallFacts;
  profile: ScaleProfileName;
}): Array<string> | null {
  const tiers: ReadonlyArray<ScaleProfileComposeTier> | null = getScaleProfile(
    data.profile,
  ).composeTiers;

  if (!tiers) {
    return null;
  }

  const separator: string = (data.compose.pathSeparator || "").trim() || ":";
  const named: Array<string> = listOf(data.compose.composeFile, separator);
  const files: Array<string> = (
    named.length > 0 ? named : [BASE_COMPOSE_FILE]
  ).filter((file: string): boolean => {
    return !OVERRIDE_FILES.includes(fileNameOf(file));
  });
  const isLowRam: boolean = files.some((file: string): boolean => {
    return fileNameOf(file) === LOW_RAM_OVERLAY_FILE;
  });
  const missing: Array<ScaleProfileComposeTier> = tiers.filter(
    (tier: ScaleProfileComposeTier): boolean => {
      return !data.compose.tiersHandedWork.includes(tier.service);
    },
  );
  const lines: Array<string> = [];

  if (isLowRam) {
    lines.push("ONEUPTIME_COMPOSE_OVERLAY=none");
  }

  const kept: Array<string> = files.filter((file: string): boolean => {
    return fileNameOf(file) !== LOW_RAM_OVERLAY_FILE;
  });
  const hasOverlay: boolean = kept.some((file: string): boolean => {
    return fileNameOf(file) === SCALE_OVERLAY_FILE;
  });

  if (tiers.length > 0 && !hasOverlay) {
    const base: number = kept.map(fileNameOf).indexOf(BASE_COMPOSE_FILE);

    kept.splice(base === -1 ? kept.length : base + 1, 0, SCALE_OVERLAY_FILE);
  }

  if (isLowRam || (tiers.length > 0 && !hasOverlay)) {
    lines.push(`COMPOSE_FILE=${kept.join(separator)}`);
  }

  const profiles: Array<string> = listOf(data.compose.composeProfiles, ",");
  const notListed: Array<string> = missing
    .map((tier: ScaleProfileComposeTier): string => {
      return tier.service;
    })
    .filter((service: string): boolean => {
      return !profiles.includes(service);
    });

  if (notListed.length > 0) {
    lines.push(`COMPOSE_PROFILES=${profiles.concat(notListed).join(",")}`);
  }

  for (const tier of missing) {
    lines.push(...(TIER_SETTINGS[tier.service] || []));

    if (tier.replicasSetting && tier.replicas !== null) {
      lines.push(`${tier.replicasSetting}=${tier.replicas}`);
    }
  }

  return lines;
}
