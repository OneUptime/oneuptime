import { AppVersion } from "../../EnvironmentConfig";
import logger from "../Logger";
import ObjectID from "../../../Types/ObjectID";
import { isRunningInKubernetes } from "../Telemetry/KubernetesResourceAttributes";
import { DataSource, DataSourceOptions } from "typeorm";

/*
 * One major version at a time, on Kubernetes too (#12864).
 *
 * The upgrade guide's first rule is to upgrade one major version at a time:
 * each major's data migrations and setting renames are written against the
 * state the one before it leaves. Docker Compose's `npm run update` refuses a
 * jump across several (Scripts/Install/Update.js); `helm upgrade` checked
 * nothing, and the migrate Job ran whatever the new image carried.
 *
 * The version an installation's database is migrated to - the newest whose
 * migrations completed on it - is kept in GlobalConfig.lastMigratedVersion,
 * written once the data migrations are done (Workers/Utils/DataMigration.ts)
 * wherever they run: the migrate Job, or the boot of a process that applies
 * the migrations itself. It only moves forward: an older version that
 * finishes them later (a pod of the previous version restarting during a
 * rollout, a rollback) finds nothing to do, and the database keeps the newer
 * version's migrations. Before it migrates
 * anything, the migrate Job (App/Migrate.ts) reads it and refuses an upgrade
 * that skips a major version from it, with the steps to take and where their
 * notes are. migrate.allowMajorSkip in the Helm chart
 * (ONEUPTIME_ALLOW_MAJOR_SKIP=true on the Job) lets one through. A new
 * installation, or one no version with the record has migrated yet, has
 * nothing to compare with and is let through; the chart's own check, from
 * the version the app Deployment runs (templates/major-version-guard.yaml),
 * covers those upgrades where it can read the cluster. Docker Compose has
 * its own check in `npm run update`, and its processes never make this one;
 * `npm run upgrade` applies the migrations with the Job's command, in a
 * one-off app container (Scripts/Install/Upgrade.js), which makes it too,
 * handed ONEUPTIME_ALLOW_MAJOR_SKIP from the environment it runs in. Outside
 * Kubernetes, what it says to run is `npm run upgrade`'s (#13238).
 *
 * A refusal is kept where OneUptime Health reads it, as the migrate Job's
 * run that failed (MigrationRun, #13116): the old release's pods, which
 * answer it during the upgrade, say why the new release never started, and
 * which major versions to take in turn, once the Job and its log are gone.
 *
 * Versions are read as Update.js reads them: "18.3.0", "v18.3.0" and
 * "enterprise-18.3.0" are major 18; "release", "unknown" (an image built
 * without APP_VERSION) and the like have none, and are never compared or
 * recorded.
 */

export const UPGRADING_DOCS_URL: string =
  "https://oneuptime.com/docs/installation/upgrading";

// The singleton row of GlobalConfig.
const GLOBAL_CONFIG_ID: string = ObjectID.getZeroObjectID().toString();

// "18.3.0" or "18.3", once "enterprise-" and "v" are taken off: Update.js's pattern.
const VERSION_PATTERN: RegExp = /^(\d+)\.(\d+)(?:\.(\d+))?/;

// Postgres: the table (a new installation) or the column (an older version) is not there yet.
const NOT_THERE_YET_CODES: ReadonlyArray<string> = ["42P01", "42703"];

export interface MajorVersionJump {
  // Whether the upgrade must stop here.
  blocked: boolean;
  // Why it stops, with the steps to take; null when it goes on.
  message: string | null;
  // What to say when it goes on all the same; null when there is nothing to say.
  warning: string | null;
}

export class MajorVersionSkipError extends Error {
  public constructor(message: string) {
    super(message);
    this.name = "MajorVersionSkipError";
  }
}

/*
 * An upgrade the check refused, handed over before it is thrown, with a
 * connection of the check's own to write it through: no pool is connected
 * yet. The connection is closed once the write is through.
 */
export interface MajorVersionRefusal {
  error: MajorVersionSkipError;
  dataSource: DataSource;
}

export default class MigratedVersion {
  /*
   * The major version of a version or image tag, or null when it names none.
   */
  public static parseMajorVersion(
    version: string | null | undefined,
  ): number | null {
    const parts: Array<number> | null = this.parseVersionParts(version);
    return parts ? parts[0]! : null;
  }

  /*
   * Major, minor and patch (0 when left out), or null as parseMajorVersion.
   */
  public static parseVersionParts(
    version: string | null | undefined,
  ): Array<number> | null {
    const text: string = String(version || "").trim();

    if (!text) {
      return null;
    }

    const normalized: string = text
      .replace(/^enterprise-/, "")
      .replace(/^v/i, "");
    const match: RegExpExecArray | null = VERSION_PATTERN.exec(normalized);

    if (!match) {
      return null;
    }

    const parts: Array<number> = [
      Number(match[1]),
      Number(match[2]),
      Number(match[3] || "0"),
    ];
    const isVersion: boolean =
      parts.every((part: number): boolean => {
        return Number.isFinite(part);
      }) && parts[0]! > 0;

    return isVersion ? parts : null;
  }

  /*
   * Whether `version` is newer than `than`: true when `than` names no
   * version, false when `version` names none.
   */
  public static isNewer(
    version: string | null | undefined,
    than: string | null | undefined,
  ): boolean {
    const parts: Array<number> | null = this.parseVersionParts(version);
    const thanParts: Array<number> | null = this.parseVersionParts(than);

    if (!parts) {
      return false;
    }

    if (!thanParts) {
      return true;
    }

    for (let index: number = 0; index < parts.length; index++) {
      if (parts[index] !== thanParts[index]) {
        return parts[index]! > thanParts[index]!;
      }
    }

    return false;
  }

  // ONEUPTIME_ALLOW_MAJOR_SKIP, as Update.js reads it.
  public static isMajorSkipAllowed(
    environment: NodeJS.ProcessEnv = process.env,
  ): boolean {
    const text: string = String(environment["ONEUPTIME_ALLOW_MAJOR_SKIP"] || "")
      .trim()
      .toLowerCase();
    return text === "true" || text === "1" || text === "yes";
  }

  /*
   * Whether an upgrade from the version the database is migrated to, to
   * `targetVersion`, skips a major version. `onKubernetes`: whether the
   * Helm chart's migrate Job runs it, rather than npm run upgrade on Docker
   * Compose, for what to run (#13238).
   */
  public static checkMajorVersionJump(data: {
    migratedVersion: string | null;
    targetVersion: string;
    allowMajorSkip: boolean;
    onKubernetes: boolean;
  }): MajorVersionJump {
    const migratedMajor: number | null = this.parseMajorVersion(
      data.migratedVersion,
    );
    const targetMajor: number | null = this.parseMajorVersion(
      data.targetVersion,
    );

    if (
      migratedMajor === null ||
      targetMajor === null ||
      targetMajor <= migratedMajor
    ) {
      return { blocked: false, message: null, warning: null };
    }

    if (targetMajor - migratedMajor === 1) {
      return {
        blocked: false,
        message: null,
        warning: `Upgrading to a new major version (${data.migratedVersion} -> ${data.targetVersion}). Its notes say what it asks of you: ${UPGRADING_DOCS_URL}`,
      };
    }

    const majors: Array<number> = [];

    for (let major: number = migratedMajor + 1; major <= targetMajor; major++) {
      majors.push(major);
    }

    const steps: Array<string> = majors.map((major: number): string => {
      return `v${major}`;
    });
    const chain: string = [`v${migratedMajor}`, ...steps].join(" -> ");

    if (data.allowMajorSkip) {
      return {
        blocked: false,
        message: null,
        warning: `Skipping multiple major versions (${data.migratedVersion} -> ${data.targetVersion}: ${chain}) because ${data.onKubernetes ? "migrate.allowMajorSkip / " : ""}ONEUPTIME_ALLOW_MAJOR_SKIP=true is set. Ensure you have a verified database backup first.`,
      };
    }

    /*
     * On Docker Compose, npm run upgrade ran this, and takes a release by
     * its major version: ONEUPTIME_UPDATE_TO=17 is 17's newest (#13238).
     */
    const inOrder: string = data.onKubernetes
      ? "with helm upgrade --version, and let its migrate Job finish between steps"
      : `with ${majors
          .map((major: number): string => {
            return `ONEUPTIME_UPDATE_TO=${major} npm run upgrade`;
          })
          .join(", then ")}`;
    const override: string = data.onKubernetes
      ? "set migrate.allowMajorSkip: true for this one upgrade (ONEUPTIME_ALLOW_MAJOR_SKIP=true on the migrate Job), with a verified database backup."
      : "with a verified database backup, run ONEUPTIME_ALLOW_MAJOR_SKIP=true npm run upgrade.";

    return {
      blocked: true,
      message: `Refusing to skip multiple major versions in one upgrade: this installation's database is migrated to OneUptime ${data.migratedVersion}, and this is ${data.targetVersion}. Upgrade one major version at a time (${chain}) so each release's database migrations and setting renames run cleanly: upgrade to the latest release of each major version in order (${steps.join(", ")}) ${inOrder}. Nothing was migrated. See ${UPGRADING_DOCS_URL}. To override this safety check anyway, ${override}`,
      warning: null,
    };
  }

  /*
   * Before any migration: throws MajorVersionSkipError when this version
   * skips a major one from the version the database is migrated to. Reads
   * the record on a connection of its own, opened with `options` and closed
   * again; when it cannot be read, there is nothing to compare with. A
   * database the Job cannot reach fails connect() right after, which retries.
   * What it says to run is the Helm chart's in a Kubernetes pod, and npm run
   * upgrade's anywhere else (#13238).
   *
   * A refusal goes to `onRefused` first, on another such connection, for
   * the Job's run to say it (#13116). It never stands in the way of the
   * refusal: a write that fails is said in the log, and the refusal is
   * thrown all the same.
   */
  public static async refuseMajorVersionSkip(data: {
    options: DataSourceOptions;
    targetVersion?: string | undefined;
    allowMajorSkip?: boolean | undefined;
    onKubernetes?: boolean | undefined;
    onRefused?: ((refusal: MajorVersionRefusal) => Promise<void>) | undefined;
  }): Promise<void> {
    const targetVersion: string = data.targetVersion ?? AppVersion;

    if (this.parseMajorVersion(targetVersion) === null) {
      return;
    }

    const jump: MajorVersionJump = this.checkMajorVersionJump({
      migratedVersion: await this.read(data.options),
      targetVersion: targetVersion,
      allowMajorSkip: data.allowMajorSkip ?? this.isMajorSkipAllowed(),
      onKubernetes: data.onKubernetes ?? isRunningInKubernetes(process.env),
    });

    if (jump.blocked) {
      const error: MajorVersionSkipError = new MajorVersionSkipError(
        jump.message || "",
      );

      if (data.onRefused) {
        await this.handOverRefusal({
          options: data.options,
          error: error,
          onRefused: data.onRefused,
        });
      }

      throw error;
    }

    if (jump.warning) {
      logger.warn(jump.warning);
    }
  }

  /*
   * GlobalConfig.lastMigratedVersion, or null: on a new installation, before
   * the migration that adds the column, before the first record, and when
   * the database cannot be read (connect() then says why).
   */
  public static async read(options: DataSourceOptions): Promise<string | null> {
    try {
      return await this.onConnectionOfItsOwn(
        options,
        (dataSource: DataSource): Promise<string | null> => {
          return this.queryRecorded(dataSource);
        },
      );
    } catch (error) {
      if (!NOT_THERE_YET_CODES.includes(this.getErrorCode(error) || "")) {
        logger.warn(
          `Could not read the version this database is migrated to, so whether this upgrade skips a major version is not checked: ${this.getErrorMessage(
            error,
          )}`,
        );
      }
      return null;
    }
  }

  // A refusal to onRefused, on a connection of its own; never throws.
  private static async handOverRefusal(data: {
    options: DataSourceOptions;
    error: MajorVersionSkipError;
    onRefused: (refusal: MajorVersionRefusal) => Promise<void>;
  }): Promise<void> {
    try {
      await this.onConnectionOfItsOwn(
        data.options,
        (dataSource: DataSource): Promise<void> => {
          return data.onRefused({ error: data.error, dataSource: dataSource });
        },
      );
    } catch (error) {
      logger.warn(
        `Could not keep this refusal where OneUptime Health reads it, so only this log says it: ${this.getErrorMessage(
          error,
        )}`,
      );
    }
  }

  /*
   * `work` on a connection of its own, opened with `options` and closed
   * again: one connection, to the primary, with no entities, migrations or
   * subscribers of the app's.
   */
  private static async onConnectionOfItsOwn<T>(
    options: DataSourceOptions,
    work: (dataSource: DataSource) => Promise<T>,
  ): Promise<T> {
    const ownOptions: Record<string, unknown> = {
      ...options,
      entities: [],
      migrations: [],
      subscribers: [],
      migrationsRun: false,
      synchronize: false,
      extra: {
        ...((options as { extra?: Record<string, unknown> }).extra || {}),
        max: 1,
      },
    };

    // One connection, to the primary: no read-replica pool.
    delete ownOptions["replication"];

    const dataSource: DataSource = new DataSource(
      ownOptions as unknown as DataSourceOptions,
    );

    try {
      await dataSource.initialize();

      return await work(dataSource);
    } finally {
      if (dataSource.isInitialized) {
        await dataSource.destroy().catch((error: unknown) => {
          logger.warn(
            `Could not close the connection the major version check opened: ${this.getErrorMessage(
              error,
            )}`,
          );
        });
      }
    }
  }

  /*
   * Records `version` as the one whose migrations completed, once the data
   * migrations are done, unless a version as new is recorded already. The
   * write is skipped when the record changed since it was read: a process of
   * another version recording at the same time. Best-effort: a failure here
   * costs the next upgrade's check, never this boot.
   */
  public static async record(
    dataSource: DataSource,
    version: string = AppVersion,
  ): Promise<void> {
    if (this.parseVersionParts(version) === null) {
      return;
    }

    try {
      const stored: string | null = await this.queryStored(dataSource);

      if (!this.isNewer(version, this.trimmed(stored))) {
        return;
      }

      /*
       * Compared with the value as stored, not as trimmed: a padded or
       * blank record is replaced like any other (#13976).
       */
      await dataSource.query(
        `UPDATE "GlobalConfig" SET "lastMigratedVersion" = $1 WHERE "_id" = $2 AND "lastMigratedVersion" IS NOT DISTINCT FROM $3`,
        [version, GLOBAL_CONFIG_ID, stored],
      );
    } catch (error) {
      logger.warn(
        `Could not record ${version} as the version this database is migrated to: ${this.getErrorMessage(
          error,
        )}`,
      );
    }
  }

  // The record, trimmed, or null when there is none or it is blank.
  private static async queryRecorded(
    dataSource: DataSource,
  ): Promise<string | null> {
    return this.trimmed(await this.queryStored(dataSource));
  }

  // GlobalConfig.lastMigratedVersion as stored, or null.
  private static async queryStored(
    dataSource: DataSource,
  ): Promise<string | null> {
    const rows: unknown = await dataSource.query(
      `SELECT "lastMigratedVersion" AS "version" FROM "GlobalConfig" WHERE "_id" = $1`,
      [GLOBAL_CONFIG_ID],
    );
    const version: unknown = Array.isArray(rows)
      ? (rows[0] as { version?: unknown } | undefined)?.version
      : undefined;

    return typeof version === "string" ? version : null;
  }

  private static trimmed(version: string | null): string | null {
    return version && version.trim() ? version.trim() : null;
  }

  private static getErrorCode(error: unknown): string | null {
    if (!error || typeof error !== "object") {
      return null;
    }

    const code: unknown =
      (error as { code?: unknown }).code ??
      (error as { driverError?: { code?: unknown } }).driverError?.code;

    return typeof code === "string" ? code : null;
  }

  private static getErrorMessage(error: unknown): string {
    return error instanceof Error ? error.message : String(error);
  }
}
