import { translationKey } from "../Translator";
import { ServerInstallKind } from "../ServerSetup/ServerSetupChecklist";
import { getInstallKindWords } from "./InstallKindWords";
import { InstallationHealthDatastoreErrorKind } from "./DatastoreErrors";

/*
 * HOW FULL POSTGRESQL'S DISK IS, AND WHAT FILLS IT (#12766).
 *
 * Every incident, alert, monitor status change, audit log and on-call event
 * lands in PostgreSQL. When its disk fills, PostgreSQL refuses writes
 * (SQLSTATE 53100, "No space left on device"), and stops once it cannot
 * write its WAL: all of OneUptime stops with it. PostgreSQL says how much
 * its databases and WAL take, but not how big the disk under them is:
 *
 *   - the Helm chart knows, and passes it as POSTGRES_VOLUME_SIZE_BYTES, with
 *     the value that sets it as POSTGRES_VOLUME_SIZE_SETTING: its own
 *     PostgreSQL's claim (postgresql.primary.persistence.size),
 *     CloudNativePG's storage (postgresOperator.cnpg.persistence.size), or,
 *     for an external PostgreSQL, externalPostgres.volumeSize when it is set;
 *   - on Docker Compose an operator sets POSTGRES_VOLUME_SIZE_BYTES for a
 *     PostgreSQL on a disk of its own. A stock install leaves it empty:
 *     PostgreSQL shares the server's disk with ClickHouse, whose disk check
 *     reads it, so it is not said twice.
 *
 * Where the size is not known there is no finding, not an "unknown" one,
 * unless PostgreSQL refused one of OneUptime's writes for its disk
 * (PostgresDiskFullWrites): that is said on any install, and, once
 * PostgreSQL no longer answers, in its own finding instead of the words
 * that say only that it does not answer.
 *
 * A replication slot that nothing uses keeps every WAL segment written since
 * it was last used, and is the classic way to fill PostgreSQL's disk. It is
 * a finding of its own, with the command that drops it, and is named in the
 * disk's finding instead when it keeps enough to be what fills the disk.
 *
 * Pure, with no Node or browser APIs: the environment is handed in.
 */

// The disk's finding: worth a look from 80% used, something to fix from 90%.
export const POSTGRES_DISK_WARN_PERCENT: number = 80;
export const POSTGRES_DISK_FIX_PERCENT: number = 90;

const GIGABYTE: number = 1000 * 1000 * 1000;

/*
 * A slot nothing uses: worth a look once it keeps more than 1 GB of WAL,
 * something to fix past 10 GB or past a fifth of the volume.
 */
export const POSTGRES_IDLE_SLOT_WARN_BYTES: number = GIGABYTE;
export const POSTGRES_IDLE_SLOT_FIX_BYTES: number = 10 * GIGABYTE;
export const POSTGRES_IDLE_SLOT_FIX_SHARE_OF_VOLUME: number = 0.2;

export const POSTGRES_VOLUME_SIZE_ENVIRONMENT_KEY: string =
  "POSTGRES_VOLUME_SIZE_BYTES";
export const POSTGRES_VOLUME_SIZE_SETTING_ENVIRONMENT_KEY: string =
  "POSTGRES_VOLUME_SIZE_SETTING";

// The values that set the size of PostgreSQL's volume, as the install names them.
export const POSTGRES_VOLUME_SETTINGS: Readonly<{
  chart: string;
  cnpg: string;
  external: string;
  compose: string;
}> = {
  chart: "postgresql.primary.persistence.size",
  cnpg: "postgresOperator.cnpg.persistence.size",
  external: "externalPostgres.volumeSize",
  compose: POSTGRES_VOLUME_SIZE_ENVIRONMENT_KEY,
};

// Where PostgreSQL's volume is, which says how it grows.
export enum PostgresVolumeSource {
  // The chart's own PostgreSQL StatefulSet.
  Chart = "chart",
  // CloudNativePG, which the chart runs.
  Cnpg = "cnpg",
  // A PostgreSQL whose disk an operator sized: an external one, or Compose's.
  External = "external",
}

// The size of PostgreSQL's volume, as the install tells it.
export interface InstallationHealthPostgresVolume {
  sizeBytes: number;
  source: PostgresVolumeSource;
}

/*
 * PostgreSQL's volume and what fills it, as the doctor read it: its
 * databases and its WAL. Left out where the size of its volume is not
 * known.
 */
export interface InstallationHealthPostgresDisk
  extends InstallationHealthPostgresVolume {
  // Every database OneUptime's role may connect to. Null: not read.
  databasesBytes: number | null;
  // Null: not read, as by a role pg_ls_waldir() refuses.
  walBytes: number | null;
}

// The replication slot nothing uses that keeps the most WAL.
export interface InstallationHealthPostgresIdleSlot {
  name: string;
  // physical or logical.
  type: string;
  retainedBytes: number;
}

// A write PostgreSQL refused for its disk, while it is remembered.
export interface InstallationHealthPostgresDiskFullWrite {
  // When, as an ISO date.
  at: string;
  // The first line of PostgreSQL's error.
  error: string;
}

// A size in bytes, or a Kubernetes quantity: 26843545600, 25Gi, 25G.
const SIZE_PATTERN: RegExp =
  /^(\d+(?:\.\d+)?)\s*(Ki|Mi|Gi|Ti|Pi|k|K|M|G|T|P)?B?$/;

const UNIT_BYTES: Readonly<Record<string, number>> = {
  "": 1,
  Ki: 1024,
  Mi: 1024 ** 2,
  Gi: 1024 ** 3,
  Ti: 1024 ** 4,
  Pi: 1024 ** 5,
  k: 1000,
  K: 1000,
  M: 1000 ** 2,
  G: 1000 ** 3,
  T: 1000 ** 4,
  P: 1000 ** 5,
};

// A size in bytes, or a quantity such as 25Gi; null when it is neither.
export const parsePostgresVolumeSize: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  if (typeof value !== "string" && typeof value !== "number") {
    return null;
  }

  const match: RegExpExecArray | null = SIZE_PATTERN.exec(String(value).trim());

  if (!match) {
    return null;
  }

  const bytes: number = Math.floor(
    Number(match[1]) * (UNIT_BYTES[match[2] || ""] || 1),
  );

  return Number.isFinite(bytes) && bytes > 0 ? bytes : null;
};

/*
 * The size of PostgreSQL's volume, from the environment the chart or
 * config.env sets; null when it is not known.
 */
export const readPostgresVolume: (
  env: Record<string, string | undefined>,
) => InstallationHealthPostgresVolume | null = (
  env: Record<string, string | undefined>,
): InstallationHealthPostgresVolume | null => {
  const sizeBytes: number | null = parsePostgresVolumeSize(
    env[POSTGRES_VOLUME_SIZE_ENVIRONMENT_KEY],
  );

  if (sizeBytes === null) {
    return null;
  }

  const setting: string = (
    env[POSTGRES_VOLUME_SIZE_SETTING_ENVIRONMENT_KEY] || ""
  ).trim();

  return {
    sizeBytes: sizeBytes,
    source:
      setting === POSTGRES_VOLUME_SETTINGS.chart
        ? PostgresVolumeSource.Chart
        : setting === POSTGRES_VOLUME_SETTINGS.cnpg
          ? PostgresVolumeSource.Cnpg
          : PostgresVolumeSource.External,
  };
};

/*
 * What PostgreSQL's databases and WAL take of its volume; null when its
 * databases were not read. WAL a role may not read counts as none, as the
 * Enterprise check counts it: the databases are most of it.
 */
export const getPostgresDiskUsedBytes: (
  disk: InstallationHealthPostgresDisk,
) => number | null = (disk: InstallationHealthPostgresDisk): number | null => {
  if (
    typeof disk.databasesBytes !== "number" ||
    !Number.isFinite(disk.databasesBytes) ||
    disk.databasesBytes < 0
  ) {
    return null;
  }

  return (
    disk.databasesBytes +
    (typeof disk.walBytes === "number" &&
    Number.isFinite(disk.walBytes) &&
    disk.walBytes > 0
      ? disk.walBytes
      : 0)
  );
};

// What the disk's finding says, by what was found.
export const INSTALLATION_HEALTH_POSTGRES_DISK_WORDS: Readonly<{
  usage: string;
  usageWithSlot: string;
  refused: string;
  refusedWithSlot: string;
  // PostgreSQL's own finding, once it does not answer.
  stopped: string;
}> = {
  usage: translationKey(
    "PostgreSQL's volume is {{percent}}% full: {{used}} of {{total}}. When it fills, PostgreSQL refuses every write, and OneUptime stops working.",
  ),
  usageWithSlot: translationKey(
    "PostgreSQL's volume is {{percent}}% full: {{used}} of {{total}}. Replication slot {{slot}}, which nothing uses, keeps {{retained}} of WAL on it. When it fills, PostgreSQL refuses every write, and OneUptime stops working.",
  ),
  refused: translationKey(
    "PostgreSQL refused a write of OneUptime's at {{time}} because its disk is full ({{error}}). While it is full, it refuses every write, and OneUptime stops working.",
  ),
  refusedWithSlot: translationKey(
    "PostgreSQL refused a write of OneUptime's at {{time}} because its disk is full ({{error}}). Replication slot {{slot}}, which nothing uses, keeps {{retained}} of WAL on it.",
  ),
  stopped: translationKey(
    "PostgreSQL does not answer, and at {{time}} it refused a write of OneUptime's because its disk is full ({{error}}). A full disk stops PostgreSQL once it cannot write its WAL.",
  ),
};

/*
 * The words of each install, the standalone quickstart's too: the one
 * shape of InstallKindWords that has them all, so each reads by its key.
 */
type WordsOfEachInstall = Readonly<{
  [ServerInstallKind.DockerCompose]: string;
  [ServerInstallKind.Kubernetes]: string;
  [ServerInstallKind.DockerComposeQuickstart]: string;
}>;

/*
 * The disk's fix where the size of its volume is known: the chart grows
 * its own PostgreSQL's claim in place, and CloudNativePG its volumes, when
 * their StorageClass allows it (templates/storage-grow.yaml); any other
 * PostgreSQL's disk is grown where it runs, and its size set again.
 *
 * Only the chart says its volume is the chart's or CloudNativePG's
 * (POSTGRES_VOLUME_SIZE_SETTING): the standalone quickstart passes no such
 * setting, so its volume is always one an operator sized, whose size it
 * reads from POSTGRES_VOLUME_SIZE_BYTES in its .env (#13059).
 */
export const INSTALLATION_HEALTH_POSTGRES_DISK_FIXES: Readonly<{
  chart: string;
  cnpg: string;
  external: { both: string; byInstallKind: WordsOfEachInstall };
}> = {
  chart: translationKey(
    "Raise {{setting}} in your Helm values and run helm upgrade: PostgreSQL's volume grows in place when its StorageClass allows volume expansion.",
  ),
  cnpg: translationKey(
    "Raise {{setting}} in your Helm values and run helm upgrade: CloudNativePG grows its volumes in place when their StorageClass allows volume expansion.",
  ),
  external: {
    both: translationKey(
      "Grow the disk PostgreSQL keeps its data on, then set {{setting}} to its new size.",
    ),
    byInstallKind: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "Grow the disk PostgreSQL keeps its data on, then set {{setting}} in config.env to its new size.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "Grow your PostgreSQL's disk where it runs, then set {{setting}} in your Helm values to its new size and run helm upgrade.",
      ),
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Grow the disk PostgreSQL keeps its data on, then set {{setting}} in .env beside compose.quickstart.yml to its new size, then run docker compose -f compose.quickstart.yml up -d.",
      ),
    },
  },
};

/*
 * A full disk on Docker Compose: the server's own, where PostgreSQL keeps
 * its data in the postgres volume. So does the standalone quickstart's
 * PostgreSQL, which reads the same words.
 */
const DISK_FULL_FIX_ON_DOCKER_COMPOSE: string = translationKey(
  "Free space on the disk of the server Docker Compose runs on, or grow it: PostgreSQL keeps its data there, in the postgres volume. An external PostgreSQL's disk is grown where it runs.",
);

/*
 * The disk's fix where the size of its volume is not known, after
 * PostgreSQL refused a write for it: the Docker Compose server's own disk,
 * the chart's values, or both.
 */
export const INSTALLATION_HEALTH_POSTGRES_DISK_FULL_FIX: Readonly<{
  both: string;
  byInstallKind: WordsOfEachInstall;
}> = {
  both: translationKey(
    "Give PostgreSQL's disk more room: on Kubernetes, raise postgresql.primary.persistence.size in your Helm values (postgresOperator.cnpg.persistence.size with CloudNativePG) and run helm upgrade; on Docker Compose, free space on the server's disk or grow it. An external PostgreSQL's disk is grown where it runs.",
  ),
  byInstallKind: {
    [ServerInstallKind.DockerCompose]: DISK_FULL_FIX_ON_DOCKER_COMPOSE,
    [ServerInstallKind.Kubernetes]: translationKey(
      "Raise postgresql.primary.persistence.size in your Helm values (postgresOperator.cnpg.persistence.size with CloudNativePG) and run helm upgrade: the volume grows in place when its StorageClass allows volume expansion. An external PostgreSQL's disk is grown where it runs.",
    ),
    [ServerInstallKind.DockerComposeQuickstart]:
      DISK_FULL_FIX_ON_DOCKER_COMPOSE,
  },
};

// A slot nothing uses: its own finding's words.
export const INSTALLATION_HEALTH_POSTGRES_IDLE_SLOT_WORDS: string =
  translationKey(
    "Replication slot {{slot}}, which nothing uses, keeps {{retained}} of WAL on PostgreSQL's disk, and keeps more until it is used again or dropped.",
  );

// A slot nothing uses: its own finding's fix, and the disk's when that names it.
export const INSTALLATION_HEALTH_POSTGRES_IDLE_SLOT_FIX: string =
  translationKey(
    "If nothing needs replication slot {{slot}} any more, drop it to free the WAL it keeps: SELECT pg_drop_replication_slot('{{slot}}'). If a standby or a tool still needs it, bring that back so it catches up.",
  );

// Every sentence above, each once, for the locales.
export const INSTALLATION_HEALTH_POSTGRES_DISK_SENTENCES: ReadonlyArray<string> =
  Array.from(
    new Set<string>([
      ...Object.values(INSTALLATION_HEALTH_POSTGRES_DISK_WORDS),
      INSTALLATION_HEALTH_POSTGRES_DISK_FIXES.chart,
      INSTALLATION_HEALTH_POSTGRES_DISK_FIXES.cnpg,
      INSTALLATION_HEALTH_POSTGRES_DISK_FIXES.external.both,
      ...Object.values(
        INSTALLATION_HEALTH_POSTGRES_DISK_FIXES.external.byInstallKind,
      ),
      INSTALLATION_HEALTH_POSTGRES_DISK_FULL_FIX.both,
      ...Object.values(
        INSTALLATION_HEALTH_POSTGRES_DISK_FULL_FIX.byInstallKind,
      ),
      INSTALLATION_HEALTH_POSTGRES_IDLE_SLOT_WORDS,
      INSTALLATION_HEALTH_POSTGRES_IDLE_SLOT_FIX,
    ]),
  );

/*
 * A finding of PostgreSQL's disk: its words, fix and values, with sizes in
 * bytes and times as ISO dates for InstallationHealth to write.
 */
export interface PostgresDiskVerdict {
  isFix: boolean;
  words?: string | undefined;
  fix?: string | undefined;
  values: Record<string, string>;
  sizes: Record<string, number>;
  times?: Record<string, string> | undefined;
  // The disk's finding names the slot: the slot's own is not said.
  isSlotNamed?: boolean | undefined;
}

/*
 * The ping errors a PostgreSQL stopped by a full disk gives: nothing
 * listens, it cannot be reached, it is starting up or recovering, or it
 * says its disk is full. A wrong password, a host that does not resolve,
 * TLS and the others say something a full disk does not explain.
 */
const STOPPED_BY_DISK_ERRORS: ReadonlyArray<InstallationHealthDatastoreErrorKind> =
  [
    InstallationHealthDatastoreErrorKind.Refused,
    InstallationHealthDatastoreErrorKind.Unreachable,
    InstallationHealthDatastoreErrorKind.Starting,
    InstallationHealthDatastoreErrorKind.DiskFull,
    InstallationHealthDatastoreErrorKind.Unknown,
  ];

/*
 * A slot's name as the drop command quotes it: PostgreSQL allows lower
 * case letters, digits and underscores only.
 */
const SLOT_NAME_PATTERN: RegExp = /^[a-z0-9_]{1,63}$/;

const isSize: (value: unknown) => value is number = (
  value: unknown,
): value is number => {
  return typeof value === "number" && Number.isFinite(value) && value > 0;
};

// The error as a sentence holds it: its first line, without its full stop.
const toErrorWords: (error: string) => string = (error: string): string => {
  return (
    (typeof error === "string" ? error : "").trim().replace(/\.+$/, "") ||
    "No space left on device"
  );
};

export default class PostgresDiskUtil {
  // A slot nothing uses that keeps more than 1 GB of WAL; null otherwise.
  public static readIdleSlot(
    slot: InstallationHealthPostgresIdleSlot | null | undefined,
  ): InstallationHealthPostgresIdleSlot | null {
    return slot &&
      typeof slot.name === "string" &&
      SLOT_NAME_PATTERN.test(slot.name) &&
      isSize(slot.retainedBytes) &&
      slot.retainedBytes > POSTGRES_IDLE_SLOT_WARN_BYTES
      ? slot
      : null;
  }

  // A remembered write PostgreSQL refused for its disk; null otherwise.
  public static readDiskFullWrite(
    write: InstallationHealthPostgresDiskFullWrite | null | undefined,
  ): InstallationHealthPostgresDiskFullWrite | null {
    return write &&
      typeof write.at === "string" &&
      !Number.isNaN(Date.parse(write.at))
      ? write
      : null;
  }

  /*
   * Whether a slot nothing uses is something to fix: past 10 GB, or past a
   * fifth of the volume where its size is known.
   */
  public static isIdleSlotFix(
    slot: InstallationHealthPostgresIdleSlot,
    volumeBytes: number | null,
  ): boolean {
    return (
      slot.retainedBytes > POSTGRES_IDLE_SLOT_FIX_BYTES ||
      (volumeBytes !== null &&
        volumeBytes > 0 &&
        slot.retainedBytes >
          volumeBytes * POSTGRES_IDLE_SLOT_FIX_SHARE_OF_VOLUME)
    );
  }

  // The fix that gives PostgreSQL's disk room, on this install.
  public static getGrowFix(data: {
    volume: InstallationHealthPostgresVolume | null;
    installKind: ServerInstallKind | null | undefined;
  }): { fix: string; values: Record<string, string> } {
    if (!data.volume) {
      return {
        fix: getInstallKindWords({
          installKind: data.installKind,
          both: INSTALLATION_HEALTH_POSTGRES_DISK_FULL_FIX.both,
          byInstallKind:
            INSTALLATION_HEALTH_POSTGRES_DISK_FULL_FIX.byInstallKind,
        }),
        values: {},
      };
    }

    if (data.volume.source === PostgresVolumeSource.Chart) {
      return {
        fix: INSTALLATION_HEALTH_POSTGRES_DISK_FIXES.chart,
        values: { setting: POSTGRES_VOLUME_SETTINGS.chart },
      };
    }

    if (data.volume.source === PostgresVolumeSource.Cnpg) {
      return {
        fix: INSTALLATION_HEALTH_POSTGRES_DISK_FIXES.cnpg,
        values: { setting: POSTGRES_VOLUME_SETTINGS.cnpg },
      };
    }

    /*
     * The chart passes externalPostgres.volumeSize; config.env, and the
     * quickstart's .env, their own variable.
     */
    return {
      fix: getInstallKindWords({
        installKind: data.installKind,
        both: INSTALLATION_HEALTH_POSTGRES_DISK_FIXES.external.both,
        byInstallKind:
          INSTALLATION_HEALTH_POSTGRES_DISK_FIXES.external.byInstallKind,
      }),
      values: {
        setting:
          data.installKind === ServerInstallKind.Kubernetes
            ? POSTGRES_VOLUME_SETTINGS.external
            : POSTGRES_VOLUME_SETTINGS.compose,
      },
    };
  }

  /*
   * PostgreSQL's disk while PostgreSQL answers: a write it refused for its
   * disk, while that is remembered, or how full its volume is, where its
   * size is known. Null when neither is worth saying. A slot nothing uses
   * that keeps enough to be something to fix (isIdleSlotFix) is named in
   * it, with the command that drops it, as dropping it frees the disk at
   * once.
   */
  public static getDisk(data: {
    disk: InstallationHealthPostgresDisk | null | undefined;
    idleSlot: InstallationHealthPostgresIdleSlot | null | undefined;
    diskFullWrite: InstallationHealthPostgresDiskFullWrite | null | undefined;
    installKind: ServerInstallKind | null | undefined;
  }): PostgresDiskVerdict | null {
    const disk: InstallationHealthPostgresDisk | null =
      data.disk &&
      isSize(data.disk.sizeBytes) &&
      (Object.values(PostgresVolumeSource) as Array<unknown>).includes(
        data.disk.source,
      )
        ? data.disk
        : null;
    const usedBytes: number | null = disk
      ? getPostgresDiskUsedBytes(disk)
      : null;
    const percent: number | null =
      disk && usedBytes !== null ? (usedBytes / disk.sizeBytes) * 100 : null;
    const refused: InstallationHealthPostgresDiskFullWrite | null =
      PostgresDiskUtil.readDiskFullWrite(data.diskFullWrite);

    if (
      !refused &&
      (percent === null || percent < POSTGRES_DISK_WARN_PERCENT)
    ) {
      return null;
    }

    const idleSlot: InstallationHealthPostgresIdleSlot | null =
      PostgresDiskUtil.readIdleSlot(data.idleSlot);
    const slot: InstallationHealthPostgresIdleSlot | null =
      idleSlot &&
      PostgresDiskUtil.isIdleSlotFix(idleSlot, disk ? disk.sizeBytes : null)
        ? idleSlot
        : null;
    const fix: { fix: string; values: Record<string, string> } = slot
      ? { fix: INSTALLATION_HEALTH_POSTGRES_IDLE_SLOT_FIX, values: {} }
      : PostgresDiskUtil.getGrowFix({
          volume: disk,
          installKind: data.installKind,
        });
    const slotValues: Record<string, string> = slot ? { slot: slot.name } : {};
    const slotSizes: Record<string, number> = slot
      ? { retained: slot.retainedBytes }
      : {};

    // A refused write says the disk is full, whatever its size is told to be.
    if (refused) {
      return {
        isFix: true,
        words: slot
          ? INSTALLATION_HEALTH_POSTGRES_DISK_WORDS.refusedWithSlot
          : INSTALLATION_HEALTH_POSTGRES_DISK_WORDS.refused,
        fix: fix.fix,
        values: {
          error: toErrorWords(refused.error),
          ...fix.values,
          ...slotValues,
        },
        sizes: slotSizes,
        times: { time: refused.at },
        isSlotNamed: Boolean(slot),
      };
    }

    return {
      isFix: percent! >= POSTGRES_DISK_FIX_PERCENT || Boolean(slot),
      words: slot
        ? INSTALLATION_HEALTH_POSTGRES_DISK_WORDS.usageWithSlot
        : INSTALLATION_HEALTH_POSTGRES_DISK_WORDS.usage,
      fix: fix.fix,
      values: {
        // Rounded down: 89.9% is not said to be 90%.
        percent: String(Math.floor(percent!)),
        ...fix.values,
        ...slotValues,
      },
      sizes: {
        used: usedBytes!,
        total: disk!.sizeBytes,
        ...slotSizes,
      },
      isSlotNamed: Boolean(slot),
    };
  }

  /*
   * A replication slot nothing uses that keeps more than 1 GB of WAL, on
   * its own: null when there is none.
   */
  public static getIdleSlot(data: {
    idleSlot: InstallationHealthPostgresIdleSlot | null | undefined;
    disk: InstallationHealthPostgresDisk | null | undefined;
  }): PostgresDiskVerdict | null {
    const slot: InstallationHealthPostgresIdleSlot | null =
      PostgresDiskUtil.readIdleSlot(data.idleSlot);

    if (!slot) {
      return null;
    }

    return {
      isFix: PostgresDiskUtil.isIdleSlotFix(
        slot,
        data.disk && isSize(data.disk.sizeBytes) ? data.disk.sizeBytes : null,
      ),
      values: { slot: slot.name },
      sizes: { retained: slot.retainedBytes },
    };
  }

  /*
   * PostgreSQL that does not answer after it refused a write of
   * OneUptime's for its disk, while that is remembered: its own finding
   * says so instead of only that it does not answer. Null when none is
   * remembered, or when its ping's error says something a full disk does
   * not explain.
   */
  public static getStopped(data: {
    // The kind of its ping's error; null where the doctor does not know it.
    errorKind: InstallationHealthDatastoreErrorKind | null;
    diskFullWrite: InstallationHealthPostgresDiskFullWrite | null | undefined;
    installKind: ServerInstallKind | null | undefined;
  }): PostgresDiskVerdict | null {
    const refused: InstallationHealthPostgresDiskFullWrite | null =
      PostgresDiskUtil.readDiskFullWrite(data.diskFullWrite);

    if (
      !refused ||
      (data.errorKind !== null &&
        !STOPPED_BY_DISK_ERRORS.includes(data.errorKind))
    ) {
      return null;
    }

    return {
      isFix: true,
      words: INSTALLATION_HEALTH_POSTGRES_DISK_WORDS.stopped,
      fix: PostgresDiskUtil.getGrowFix({
        volume: null,
        installKind: data.installKind,
      }).fix,
      values: { error: toErrorWords(refused.error) },
      sizes: {},
      times: { time: refused.at },
    };
  }
}
