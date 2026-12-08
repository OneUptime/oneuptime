import { translationKey } from "../Translator";
import VersionUtil from "../../Utils/VersionUtil";
import MigrationRunUtil, {
  MigrationRunPhase,
  MigrationRunSnapshot,
  MigrationRunStatus,
} from "../Database/MigrationRun";
import { ServerInstallKind } from "../ServerSetup/ServerSetupChecklist";
import {
  InstallationHealthMigrateJob,
  MIGRATE_JOB_UNKNOWN_VALUES,
} from "./MigrateJob";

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
 * Better still is what the new release's runner keeps of its run while it
 * goes (MigrationRun, Types/Database/MigrationRun): the migration it is on,
 * its place, and a heartbeat every 15 seconds. The latest run of a release
 * newer than this one is the upgrade: being applied while its heartbeat
 * goes on, stopped once it has been silent for 2 minutes, failed with the
 * error it recorded, and over once it is done. The failures are read only
 * when no newer release has a run: before its runner kept one.
 *
 * A run that failed in the migrate Job's check of the major version was
 * refused before it migrated anything, as it skips one (#13116): running
 * it again is refused again, so its fix takes the major versions in turn.
 *
 * Pure, with no Node or browser APIs.
 */

export enum InstallationHealthUpgradeState {
  // A migration of it failed: the upgrade stopped there.
  Failed = "failed",
  // Its migrations are being applied: this release serves until they are.
  Running = "running",
  /*
   * What applied its migrations stopped saying it goes on - killed, or cut
   * off from the database - before it could say how it ended.
   */
  Stopped = "stopped",
}

// An upgrade to a newer release than this server runs, that has not finished.
export interface InstallationHealthUpgrade {
  // The release it upgrades to: "18.4.0".
  targetVersion: string;
  state: InstallationHealthUpgradeState;
  // The migration it is on, or stopped at; empty when it was between two.
  migrationName: string;
  // Why that migration failed, as its runner recorded it.
  reason: string;
  // When it failed (ISO); null when not known.
  failedAt: string | null;
  /*
   * What its run's row says besides (MigrationRun): the migration's place
   * among the ones its step applies, from 1, and how many; how long that
   * migration - or the run, between two - has run; and how long since the
   * run last said it goes on. Left out of what the failures alone tell,
   * and by a server from before them.
   */
  migrationIndex?: number | null | undefined;
  migrationTotal?: number | null | undefined;
  runningForMs?: number | null | undefined;
  silentForMs?: number | null | undefined;
  /*
   * The migrate Job refused it before it migrated anything, as it skips a
   * major version from the one the database is migrated to: its run failed
   * in MajorVersionCheck (#13116). Left out otherwise, and by a server from
   * before it, which tells it as any other failure, with the refusal as
   * its error.
   */
  isMajorVersionSkip?: boolean | undefined;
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
 * as it is - and the app itself on Docker Compose. On Kubernetes, in the
 * words of a failed migration's own fix (MigrationFailed, #12889): the
 * release and namespace the pod was told, and the chart of the release the
 * upgrade is to, with --reset-then-reuse-values.
 *
 * With migrate.enabled: false the chart renders no migrate Job, and each
 * pod applies the migrations as it starts (#13067): restarting the new
 * release's app pods runs it again, and their log holds the error.
 *
 * The standalone quickstart (compose.quickstart.yml, #13059) has no npm
 * run update: its update downloads compose.quickstart.yml and
 * compose.quickstart.seccomp.json again and pulls, and its app runs the
 * migration again when it starts, as on Docker Compose.
 */
export const INSTALLATION_HEALTH_UPGRADE_STUCK_FIX: Readonly<{
  kubernetes: string;
  kubernetesWithoutMigrateJob: string;
  dockerCompose: string;
  quickstart: string;
}> = {
  kubernetes: translationKey(
    "Fix what the error names, then run the migrate Job again (restarting pods does not): kubectl delete job -n {{namespace}} -l app={{release}}-migrate, then helm upgrade {{release}} oneuptime/oneuptime -n {{namespace}} --version {{chartVersion}} --reset-then-reuse-values. Under Argo CD, delete the Job and sync. Its log: kubectl logs -n {{namespace}} -l app={{release}}-migrate --prefix --tail=-1.",
  ),
  kubernetesWithoutMigrateJob: translationKey(
    "Fix what the error names, then restart the app's pods, which run the migration again as they start (migrate.enabled: false): kubectl rollout restart deployment -n {{namespace}} {{release}}-app. Their log: kubectl logs -n {{namespace}} -l app={{release}}-app --prefix --tail=-1.",
  ),
  dockerCompose: translationKey(
    "Fix what the error names, then run npm run update again: OneUptime runs the migration again when it starts.",
  ),
  quickstart: translationKey(
    "Fix what the error names, then run the update again: download compose.quickstart.yml and compose.quickstart.seccomp.json again, then run docker compose -f compose.quickstart.yml pull and docker compose -f compose.quickstart.yml up -d. OneUptime runs the migration again when it starts.",
  ),
};

/*
 * An upgrade whose migrations are being applied, on a migration whose place
 * is not known, and between two migrations: the catalogue's
 * UpgradeInProgress words name the migration and its place.
 */
export const INSTALLATION_HEALTH_UPGRADE_IN_PROGRESS_WORDS: Readonly<{
  migration: string;
  betweenMigrations: string;
}> = {
  migration: translationKey(
    "Upgrading to {{target}}: migration {{name}} has run for {{elapsed}}. OneUptime keeps serving on {{current}} until it finishes.",
  ),
  betweenMigrations: translationKey(
    "Upgrading to {{target}}: its migrations have run for {{elapsed}}. OneUptime keeps serving on {{current}} until they finish.",
  ),
};

/*
 * An upgrade that stopped, besides the catalogue's UpgradeStuck words (a
 * migration of it failed): one that failed between two migrations, and one
 * whose runner stopped saying it goes on, in a migration or between two.
 */
export const INSTALLATION_HEALTH_UPGRADE_STUCK_WORDS: Readonly<{
  failedBetweenMigrations: string;
  stopped: string;
  stoppedBetweenMigrations: string;
}> = {
  failedBetweenMigrations: translationKey(
    "The upgrade to {{target}} stopped on {{time}}, so OneUptime still runs {{current}}. The error: {{reason}}",
  ),
  stopped: translationKey(
    "The upgrade to {{target}} stopped reporting {{silence}} ago, in its database migration {{name}}, so OneUptime still runs {{current}}. What applied it stopped without saying why: it was killed, or lost the database.",
  ),
  stoppedBetweenMigrations: translationKey(
    "The upgrade to {{target}} stopped reporting {{silence}} ago, so OneUptime still runs {{current}}. What applied its migrations stopped without saying why: it was killed, or lost the database.",
  ),
};

/*
 * The fix of an upgrade whose runner stopped saying it goes on: see why it
 * stopped, then apply what is left, the install's own way; on an install
 * that does not say what it is, both ways. On Kubernetes without a migrate
 * Job (migrate.enabled: false, #13067), what stopped is a pod, which
 * applies what is left when it starts again. On the standalone quickstart
 * (#13059), its app, whose log docker compose -f compose.quickstart.yml
 * shows, and which its own update starts again.
 */
export const INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX: Readonly<{
  kubernetes: string;
  kubernetesWithoutMigrateJob: string;
  dockerCompose: string;
  anyInstall: string;
  quickstart: string;
}> = {
  kubernetes: translationKey(
    "See why the migrate Job stopped: kubectl describe job -n {{namespace}} -l app={{release}}-migrate, or diagnose.sh. Then run it again (restarting pods does not): kubectl delete job -n {{namespace}} -l app={{release}}-migrate, then helm upgrade {{release}} oneuptime/oneuptime -n {{namespace}} --version {{chartVersion}} --reset-then-reuse-values. Under Argo CD, delete the Job and sync. It applies the migrations that are left.",
  ),
  kubernetesWithoutMigrateJob: translationKey(
    "See why the pod applying the migrations stopped: kubectl get pods -n {{namespace}} shows the pods that restarted, and kubectl describe pod -n {{namespace}} with a pod's name says why. Then restart the app's pods, which apply the migrations that are left as they start (migrate.enabled: false): kubectl rollout restart deployment -n {{namespace}} {{release}}-app.",
  ),
  dockerCompose: translationKey(
    "See why OneUptime stopped in docker compose logs app, then run npm run update again: OneUptime applies the migrations that are left when it starts.",
  ),
  anyInstall: translationKey(
    "See why it stopped in its log, then run the upgrade again: on Kubernetes, delete the migrate Job and run helm upgrade; on Docker Compose, run npm run update.",
  ),
  quickstart: translationKey(
    "See why OneUptime stopped in docker compose -f compose.quickstart.yml logs app, then run the update again: download compose.quickstart.yml and compose.quickstart.seccomp.json again, then run docker compose -f compose.quickstart.yml pull and docker compose -f compose.quickstart.yml up -d. OneUptime applies the migrations that are left when it starts.",
  ),
};

/*
 * An upgrade the migrate Job refused before it migrated anything, as it
 * skips a major version from the one the database is migrated to
 * (Server/Utils/Database/MigratedVersion, #12864). The same upgrade is
 * refused again, so the fix takes the major versions in turn ({{steps}}:
 * "18 → 19 → 20"), each with the latest chart of that major version.
 * Only the chart's migrate Job makes the check, so its words are
 * Kubernetes' (#13116).
 */
export const INSTALLATION_HEALTH_UPGRADE_REFUSED_WORDS: Readonly<{
  words: string;
  fix: string;
}> = {
  words: translationKey(
    "The migrate Job refused the upgrade to {{target}} on {{time}}, before it migrated anything, as it skips a major version: OneUptime still runs {{current}}.",
  ),
  fix: translationKey(
    "Upgrade one major version at a time ({{steps}}), with the latest chart of each in turn: helm upgrade {{release}} oneuptime/oneuptime -n {{namespace}} --version <chart version> --reset-then-reuse-values, and let its migrate Job finish before the next. Under Argo CD, set the chart version and sync, one major version at a time. To skip one anyway, with a backup you have checked, set migrate.allowMajorSkip: true for that upgrade.",
  ),
};

// The most major versions a refused upgrade's fix lists one by one.
const MAX_MAJOR_VERSION_STEPS: number = 10;

/*
 * The major versions from this release's to the one an upgrade goes to,
 * in turn: "18 → 19 → 20". Only the ends, past MAX_MAJOR_VERSION_STEPS.
 */
const majorVersionStepsOf: (
  currentVersion: string,
  targetVersion: string,
) => string = (currentVersion: string, targetVersion: string): string => {
  const from: number | null = VersionUtil.parse(currentVersion)?.major ?? null;
  const to: number | null = VersionUtil.parse(targetVersion)?.major ?? null;

  if (to === null) {
    return targetVersion;
  }

  if (from === null || from >= to) {
    return String(to);
  }

  if (to - from > MAX_MAJOR_VERSION_STEPS) {
    return `${from} → … → ${to}`;
  }

  const steps: Array<string> = [];

  for (let major: number = from; major <= to; major++) {
    steps.push(String(major));
  }

  return steps.join(" → ");
};

/*
 * What OneUptime Health says of an upgrade (describe), and what fills it
 * in: InstallationHealthUtil.upgradeFindings makes the finding of it.
 */
export interface UpgradeHealthSentence {
  // Stopped, so something to fix; else being applied, worth a look.
  isStuck: boolean;
  // The words and the fix; null where the catalogue's own are said.
  words: string | null;
  fix: string | null;
  values: Record<string, string>;
  // How long, in milliseconds, by placeholder: {{elapsed}}, {{silence}}.
  durations: Record<string, number>;
  // When (ISO), by placeholder: {{time}}.
  times: Record<string, string>;
}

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

// A count a row or an answer holds: a whole number, from 0.
const countOf: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  return typeof value === "number" && Number.isInteger(value) && value >= 0
    ? value
    : null;
};

// How long, in milliseconds: a number from 0.
const durationOf: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  return typeof value === "number" && Number.isFinite(value) && value >= 0
    ? value
    : null;
};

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
   * The upgrade under way, from the latest runs of the migrations (newest
   * first, as MigrationRunReader reads them): the latest run of a release
   * newer than `currentVersion` says how it goes (fromRun). Without one -
   * before its runner kept a run - the failures say whether it stopped
   * (fromFailures).
   */
  public static fromRuns(data: {
    currentVersion: string;
    runs: Array<MigrationRunSnapshot>;
    failures: Array<UpgradeMigrationFailure>;
    nowMs: number;
  }): InstallationHealthUpgrade | null {
    const run: MigrationRunSnapshot | undefined = data.runs.find(
      (candidate: MigrationRunSnapshot): boolean => {
        return (
          VersionUtil.compare(candidate.appVersion, data.currentVersion) === 1
        );
      },
    );

    if (!run) {
      return UpgradeHealthUtil.fromFailures({
        currentVersion: data.currentVersion,
        failures: data.failures,
        nowMs: data.nowMs,
      });
    }

    return UpgradeHealthUtil.fromRun(run);
  }

  /*
   * A newer release's run, as an upgrade: being applied while its heartbeat
   * goes on, stopped once it has been silent for longer than
   * MIGRATION_RUN_STOPPED_AFTER_MS, failed with the error it recorded. A run
   * that is done, or that stopped or failed more than
   * UPGRADE_FAILURE_SHOWN_FOR_MS before it was read, is no upgrade to tell.
   */
  public static fromRun(
    run: MigrationRunSnapshot,
  ): InstallationHealthUpgrade | null {
    const readAtMs: number = Date.parse(run.readAt);
    const upgrade: InstallationHealthUpgrade = {
      targetVersion:
        VersionUtil.canonicalize(run.appVersion) || String(run.appVersion),
      state: InstallationHealthUpgradeState.Running,
      migrationName: run.migrationName || "",
      reason: run.errorMessage || UPGRADE_NO_ERROR_RECORDED,
      failedAt: null,
      migrationIndex: run.migrationIndex,
      migrationTotal: run.migrationTotal,
    };

    if (run.status === MigrationRunStatus.Done) {
      return null;
    }

    if (run.status === MigrationRunStatus.Running) {
      if (!MigrationRunUtil.isStopped(run)) {
        return {
          ...upgrade,
          runningForMs: MigrationRunUtil.getRunningForMs(run),
        };
      }

      const silentForMs: number = MigrationRunUtil.getSilentForMs(run);

      return silentForMs > UPGRADE_FAILURE_SHOWN_FOR_MS
        ? null
        : {
            ...upgrade,
            state: InstallationHealthUpgradeState.Stopped,
            silentForMs: silentForMs,
          };
    }

    const failedAt: string = run.finishedAt || run.heartbeatAt;

    return readAtMs - Date.parse(failedAt) > UPGRADE_FAILURE_SHOWN_FOR_MS
      ? null
      : {
          ...upgrade,
          state: InstallationHealthUpgradeState.Failed,
          failedAt: failedAt,
          // Refused for skipping a major version (#13116).
          ...(run.phase === MigrationRunPhase.MajorVersionCheck
            ? { isMajorVersionSkip: true }
            : {}),
        };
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

    // An upgrade between two migrations names none (#12883).
    if (
      !VersionUtil.isValid(targetVersion) ||
      typeof state !== "string" ||
      !STATES.includes(state) ||
      typeof migrationName !== "string"
    ) {
      return null;
    }

    const upgrade: InstallationHealthUpgrade = {
      targetVersion: String(targetVersion),
      state: state as InstallationHealthUpgradeState,
      migrationName: migrationName.trim(),
      reason:
        typeof value["reason"] === "string" && value["reason"].trim()
          ? value["reason"].trim()
          : UPGRADE_NO_ERROR_RECORDED,
      failedAt: isTime(value["failedAt"]) ? value["failedAt"] : null,
    };
    const extras: Record<string, number | null> = {
      migrationIndex: countOf(value["migrationIndex"]),
      migrationTotal: countOf(value["migrationTotal"]),
      runningForMs: durationOf(value["runningForMs"]),
      silentForMs: durationOf(value["silentForMs"]),
    };

    // What a server from before the runs' rows answered reads as it was.
    for (const [key, extra] of Object.entries(extras)) {
      if (extra !== null) {
        (upgrade as unknown as Record<string, unknown>)[key] = extra;
      }
    }

    // Only an upgrade that failed was refused (#13116).
    if (
      value["isMajorVersionSkip"] === true &&
      upgrade.state === InstallationHealthUpgradeState.Failed
    ) {
      upgrade.isMajorVersionSkip = true;
    }

    return upgrade;
  }

  /*
   * What OneUptime Health says of an upgrade: being applied, with the
   * migration it is on, its place and how long it has run; stopped, with
   * how long it has been silent; failed, with its error. The fix is the
   * install's own (installKind); on one that does not say, both. On
   * Kubernetes it names the chart's migrate Job (migrateJob, #12889) - and
   * where there is none (null: migrate.enabled: false, read as
   * getMigrationFixOn reads it), the app's pods, which run the migrations
   * as they start (#13067). A reader that did not ask (undefined) is told
   * the Job's, which the chart runs unless told not to.
   */
  public static describe(data: {
    upgrade: InstallationHealthUpgrade;
    currentVersion: string;
    installKind?: ServerInstallKind | null | undefined;
    migrateJob?: InstallationHealthMigrateJob | null | undefined;
  }): UpgradeHealthSentence {
    const upgrade: InstallationHealthUpgrade = data.upgrade;
    const name: string = upgrade.migrationName.trim();
    const values: Record<string, string> = {
      target: upgrade.targetVersion,
      current: data.currentVersion,
      ...(name ? { name: name } : {}),
    };
    const isKubernetes: boolean =
      data.installKind === ServerInstallKind.Kubernetes;
    const isDockerCompose: boolean =
      data.installKind === ServerInstallKind.DockerCompose;
    // The standalone quickstart's own words (#13059), never npm run update.
    const isQuickstart: boolean =
      data.installKind === ServerInstallKind.DockerComposeQuickstart;
    const isWithoutMigrateJob: boolean = data.migrateJob === null;
    /*
     * What the Kubernetes fix names: the release and namespace the pod was
     * told, or placeholders, and the chart of the release it upgrades to,
     * whose migrate Job runs again - not this one's.
     */
    const fixValues: Record<string, string> = isKubernetes
      ? {
          release:
            data.migrateJob?.release || MIGRATE_JOB_UNKNOWN_VALUES.release,
          namespace:
            data.migrateJob?.namespace || MIGRATE_JOB_UNKNOWN_VALUES.namespace,
          chartVersion:
            upgrade.targetVersion || MIGRATE_JOB_UNKNOWN_VALUES.chartVersion,
        }
      : {};

    if (upgrade.state === InstallationHealthUpgradeState.Running) {
      const index: number | null = countOf(upgrade.migrationIndex);
      const total: number | null = countOf(upgrade.migrationTotal);
      const isPlaced: boolean =
        Boolean(name) &&
        index !== null &&
        total !== null &&
        index >= 1 &&
        index <= total;

      return {
        isStuck: false,
        words: isPlaced
          ? null
          : name
            ? INSTALLATION_HEALTH_UPGRADE_IN_PROGRESS_WORDS.migration
            : INSTALLATION_HEALTH_UPGRADE_IN_PROGRESS_WORDS.betweenMigrations,
        fix: null,
        values: isPlaced
          ? { ...values, index: String(index), total: String(total) }
          : values,
        durations: { elapsed: durationOf(upgrade.runningForMs) || 0 },
        times: {},
      };
    }

    if (upgrade.state === InstallationHealthUpgradeState.Stopped) {
      return {
        isStuck: true,
        words: name
          ? INSTALLATION_HEALTH_UPGRADE_STUCK_WORDS.stopped
          : INSTALLATION_HEALTH_UPGRADE_STUCK_WORDS.stoppedBetweenMigrations,
        fix: isKubernetes
          ? isWithoutMigrateJob
            ? INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX.kubernetesWithoutMigrateJob
            : INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX.kubernetes
          : isDockerCompose
            ? INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX.dockerCompose
            : isQuickstart
              ? INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX.quickstart
              : INSTALLATION_HEALTH_UPGRADE_STOPPED_FIX.anyInstall,
        values: { ...values, ...fixValues },
        durations: { silence: durationOf(upgrade.silentForMs) || 0 },
        times: {},
      };
    }

    /*
     * Refused for skipping a major version (#13116): nothing was migrated,
     * and the same upgrade is refused again. Its fix takes the major
     * versions in turn, from this release's, with the release and
     * namespace the pod was told: only the chart's migrate Job refuses one.
     * The standalone quickstart has none: its words never name the chart,
     * and such a run reads there as any other failure.
     */
    if (upgrade.isMajorVersionSkip && !isQuickstart) {
      return {
        isStuck: true,
        words: INSTALLATION_HEALTH_UPGRADE_REFUSED_WORDS.words,
        fix: INSTALLATION_HEALTH_UPGRADE_REFUSED_WORDS.fix,
        values: {
          ...values,
          release:
            data.migrateJob?.release || MIGRATE_JOB_UNKNOWN_VALUES.release,
          namespace:
            data.migrateJob?.namespace || MIGRATE_JOB_UNKNOWN_VALUES.namespace,
          steps: majorVersionStepsOf(
            data.currentVersion,
            upgrade.targetVersion,
          ),
        },
        durations: {},
        times: upgrade.failedAt ? { time: upgrade.failedAt } : {},
      };
    }

    return {
      isStuck: true,
      words: name
        ? null
        : INSTALLATION_HEALTH_UPGRADE_STUCK_WORDS.failedBetweenMigrations,
      fix: isKubernetes
        ? isWithoutMigrateJob
          ? INSTALLATION_HEALTH_UPGRADE_STUCK_FIX.kubernetesWithoutMigrateJob
          : INSTALLATION_HEALTH_UPGRADE_STUCK_FIX.kubernetes
        : isDockerCompose
          ? INSTALLATION_HEALTH_UPGRADE_STUCK_FIX.dockerCompose
          : isQuickstart
            ? INSTALLATION_HEALTH_UPGRADE_STUCK_FIX.quickstart
            : null,
      values: { ...values, ...fixValues, reason: upgrade.reason },
      durations: {},
      times: upgrade.failedAt ? { time: upgrade.failedAt } : {},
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
