import { translationKey } from "../Translator";
import VersionUtil from "../../Utils/VersionUtil";

/*
 * AN UPGRADE THAT HAS NOT FINISHED, AS ONEUPTIME HEALTH SAYS IT (#12883).
 *
 * On Kubernetes the migrate Job applies a new release's migrations while the
 * old release's pods serve: a new pod waits, unready, until the schema
 * migrations it needs are applied (Server/Infrastructure/Postgres/
 * SchemaMigrationWait). So while an upgrade is stuck, OneUptime Health is
 * answered by the old release, which judges the migrations by its own list:
 * none of its own is pending, the new release's failed migration is not one
 * of them, and the Migrations page read "Up to date".
 *
 * What the old release reads of the new one is what every runner records
 * when a migration fails (MigrationFailure), with the release that ran it:
 * a failure of a release newer than this one, of a migration the database
 * has not applied since, is an upgrade that stopped. Only a failure of the
 * last 48 hours counts, so that an upgrade given up for good - rolled back
 * to this release - leaves no finding behind. The rows outlive the migrate
 * Job, which Kubernetes deletes with its log a day after it ends.
 *
 * Pure, with no Node or browser APIs.
 */

export enum InstallationHealthUpgradeState {
  // A migration of it failed: the upgrade stopped there.
  Failed = "failed",
}

// An upgrade to a newer release than this server runs, that has not finished.
export interface InstallationHealthUpgrade {
  // The release it upgrades to: "18.4.0".
  targetVersion: string;
  state: InstallationHealthUpgradeState;
  // The migration it stopped at.
  migrationName: string;
  // Why that migration failed, as its runner recorded it.
  reason: string;
  // When it failed (ISO); null when not known.
  failedAt: string | null;
}

/*
 * A failed attempt a runner recorded (MigrationFailure), as the Migrations
 * page lists it, with whether the database has applied the migration since.
 */
export interface UpgradeMigrationFailure {
  migrationName: string;
  errorMessage: string;
  attemptedAt: string | null;
  // The release that ran it; null on a row that does not say.
  appVersion: string | null;
  isApplied: boolean;
}

// How long a newer release's failed migration says its upgrade stopped.
export const UPGRADE_FAILURE_SHOWN_FOR_MS: number = 48 * 60 * 60 * 1000;

// What the finding says of a failure whose runner recorded no error.
export const UPGRADE_NO_ERROR_RECORDED: string = "no error was recorded";

/*
 * The fix of an upgrade that stopped, on an install that says what it is
 * (ServerInstallKind): what runs the migration again. A new migrate Job
 * runs it on Kubernetes - the failed one is deleted first, since a Job
 * named after its image (migrate.gitopsSafeNaming) would otherwise be kept
 * as it is - and the app itself on Docker Compose.
 */
export const INSTALLATION_HEALTH_UPGRADE_STUCK_FIX: Readonly<{
  kubernetes: string;
  dockerCompose: string;
}> = {
  kubernetes: translationKey(
    "Fix what the error names. Then delete the failed migrate Job (kubectl delete job -n <namespace> -l app=<release>-migrate) and run helm upgrade again: a new migrate Job runs the migration again.",
  ),
  dockerCompose: translationKey(
    "Fix what the error names, then run npm run update again: OneUptime runs the migration again when it starts.",
  ),
};

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

const isTime: (value: unknown) => value is string = (
  value: unknown,
): value is string => {
  return typeof value === "string" && !Number.isNaN(Date.parse(value));
};

const STATES: ReadonlyArray<string> = Object.values(
  InstallationHealthUpgradeState,
);

export default class UpgradeHealthUtil {
  /*
   * The failed attempts of one runner's status (`recentFailures`), read
   * strictly: a row without a migration's name is none.
   */
  public static readFailures(value: unknown): Array<UpgradeMigrationFailure> {
    if (!Array.isArray(value)) {
      return [];
    }

    const failures: Array<UpgradeMigrationFailure> = [];

    for (const row of value) {
      if (!isObject(row)) {
        continue;
      }

      const migrationName: string =
        typeof row["migrationName"] === "string"
          ? row["migrationName"].trim()
          : "";

      if (!migrationName) {
        continue;
      }

      failures.push({
        migrationName: migrationName,
        errorMessage:
          typeof row["errorMessage"] === "string" ? row["errorMessage"] : "",
        attemptedAt: isTime(row["attemptedAt"]) ? row["attemptedAt"] : null,
        appVersion:
          typeof row["appVersion"] === "string" ? row["appVersion"] : null,
        isApplied: row["isApplied"] === true,
      });
    }

    return failures;
  }

  /*
   * The upgrade that stopped, from the failures the runners recorded: the
   * latest failure, in the last UPGRADE_FAILURE_SHOWN_FOR_MS, of a
   * migration the database has not applied, that a release newer than
   * `currentVersion` ran. Null when there is none - a failure of this
   * release's own migrations is MigrationFailed's - and on a server that
   * cannot tell its version ("unknown"), which is newer than nothing.
   */
  public static fromFailures(data: {
    currentVersion: string;
    failures: Array<UpgradeMigrationFailure>;
    nowMs: number;
  }): InstallationHealthUpgrade | null {
    let latest: UpgradeMigrationFailure | null = null;
    let latestAtMs: number = Number.NEGATIVE_INFINITY;

    for (const failure of data.failures) {
      if (failure.isApplied || !failure.attemptedAt) {
        continue;
      }

      if (VersionUtil.compare(failure.appVersion, data.currentVersion) !== 1) {
        continue;
      }

      const atMs: number = Date.parse(failure.attemptedAt);

      if (
        Number.isNaN(atMs) ||
        data.nowMs - atMs > UPGRADE_FAILURE_SHOWN_FOR_MS ||
        atMs <= latestAtMs
      ) {
        continue;
      }

      latest = failure;
      latestAtMs = atMs;
    }

    if (!latest) {
      return null;
    }

    return {
      targetVersion:
        VersionUtil.canonicalize(latest.appVersion) ||
        String(latest.appVersion),
      state: InstallationHealthUpgradeState.Failed,
      migrationName: latest.migrationName,
      reason: latest.errorMessage.trim() || UPGRADE_NO_ERROR_RECORDED,
      failedAt: latest.attemptedAt,
    };
  }

  // An upgrade as a server answered it, read strictly: anything else is none.
  public static read(value: unknown): InstallationHealthUpgrade | null {
    if (!isObject(value)) {
      return null;
    }

    const targetVersion: unknown = value["targetVersion"];
    const state: unknown = value["state"];
    const migrationName: unknown = value["migrationName"];

    if (
      !VersionUtil.isValid(targetVersion) ||
      typeof state !== "string" ||
      !STATES.includes(state) ||
      typeof migrationName !== "string" ||
      !migrationName.trim()
    ) {
      return null;
    }

    return {
      targetVersion: String(targetVersion),
      state: state as InstallationHealthUpgradeState,
      migrationName: migrationName.trim(),
      reason:
        typeof value["reason"] === "string" && value["reason"].trim()
          ? value["reason"].trim()
          : UPGRADE_NO_ERROR_RECORDED,
      failedAt: isTime(value["failedAt"]) ? value["failedAt"] : null,
    };
  }

  /*
   * Whether the upgrade brings this server to `version` or past it: then
   * "a newer release is out" says nothing it does not, and its fix - to
   * upgrade - would send the admin to start over what has stopped.
   */
  public static reaches(
    upgrade: InstallationHealthUpgrade,
    version: string,
  ): boolean {
    const comparison: number | null = VersionUtil.compare(
      upgrade.targetVersion,
      version,
    );

    return comparison === 0 || comparison === 1;
  }
}
