import { Readable } from "stream";
import BackupRunService from "Common/Server/Services/BackupRunService";
import BackupSettingService from "Common/Server/Services/BackupSettingService";
import BackupSettingsUtil, {
  BackupDestinationSettings,
} from "Common/Server/Utils/Backup/BackupSettings";
import BackupRun from "Common/Models/DatabaseModels/BackupRun";
import BackupSetting from "Common/Models/DatabaseModels/BackupSetting";
import {
  BackupManifest,
  BackupPostgresCounts,
} from "Common/Types/Backup/BackupManifest";
import {
  BACKUP_DRILL_COULD_NOT_RUN_KEY,
  BACKUP_DRILL_RESTORE_SECONDS_KEY,
} from "Common/Types/Backup/BackupRestoreChecks";
import {
  BackupRunKind,
  BackupRunStatus,
  BackupRunTrigger,
  BackupStepKey,
  DRILL_STEP_KEYS,
} from "Common/Types/Backup/BackupRunTypes";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject, JSONValue } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import logger from "Common/Server/Utils/Logger";
import {
  getBackupClickhouseFolderKey,
  getBackupPostgresKey,
} from "./BackupLayout";
import BackupRunner from "./BackupRunner";
import BackupRunRecorder, {
  BackupRunCancelledError,
  BackupRunIdentity,
} from "./BackupRunRecorder";
import ClickhouseBackupEngine, {
  ClickhouseBackupStatus,
} from "./ClickHouse/ClickhouseBackupEngine";
import PostgresBackupEngine, {
  getSuffixedDatabaseName,
  PostgresServerInfo,
} from "./Postgres/PostgresBackupEngine";
import { buildRestorePreview, RestorePreview } from "./RestorePreview";
import { errorText } from "./Storage/BackupHttp";
import { BackupDownload, BackupStorage } from "./Storage/BackupStorage";

/*
 * ONE RESTORE DRILL (#12907), STEP BY STEP, AS ITS BackupRun ROW SHOWS IT.
 *
 * A backup used to count once pg_restore had read its table of contents:
 * nothing ever restored one, so a dump damaged after its table of
 * contents, or one this version cannot restore, was found in the incident.
 * The drill restores the newest backup, the way a restore would, but beside
 * the live data rather than over it:
 *
 *   Check the backup     the newest backup that succeeded at the destination:
 *                        its files and manifest are there, and this
 *                        installation can restore it (RestorePreview)
 *   Restore PostgreSQL   into a scratch database beside the live one, its
 *                        checksum checked, its projects, users, monitors and
 *                        status pages counted against the backup's
 *   Restore ClickHouse   into a scratch database beside the live one, when
 *                        its disk has room for it; its tables and rows counted
 *   Clean up             the scratch databases dropped
 *
 * Nothing OneUptime uses is touched. The scratch databases are dropped
 * whatever happens: when a step fails, when a master admin cancels, and -
 * when the worker stopped half way - by the next tick (recoverInterrupted).
 * How long the restores took is kept in the row's runnerState: it is about
 * how long a restore takes in an incident. A drill that fails is emailed,
 * as a restore that fails is. One that could not run - OneUptime restarted
 * while it ran, there was no backup to restore, or no scratch database
 * could be made - says so in its runnerState (couldNotRun), so Server Setup
 * never says a backup did not restore when nothing was tried.
 */

// A drill restores ClickHouse only when its disk has this much more free than the backup's size.
export const RESTORE_DRILL_CLICKHOUSE_ROOM_FACTOR: number = 1.25;

// What a drill records in runnerState, as it sets each thing up.
export interface RestoreDrillState {
  postgresDatabase?: string | undefined;
  clickhouseDatabase?: string | undefined;
  // How long the restores took, in whole seconds.
  restoreSeconds?: number | undefined;
  // Why ClickHouse was not restored, when it was in the backup and was not.
  clickhouseNotRestored?: string | undefined;
  // A drill that failed without trying the backup: it could not run.
  couldNotRun?: boolean | undefined;
}

/*
 * A drill that failed before it could try the backup (#12907): it proves
 * nothing either way, and is said as a drill that could not run.
 */
export class RestoreDrillCouldNotRunError extends Error {}

export function readRestoreDrillState(
  value: JSONObject | undefined | null,
): RestoreDrillState {
  const state: RestoreDrillState = {};

  if (!value || typeof value !== "object") {
    return state;
  }

  const text: (key: string) => string | undefined = (
    key: string,
  ): string | undefined => {
    const item: JSONValue | undefined = value[key];
    return typeof item === "string" && item ? item : undefined;
  };

  const postgresDatabase: string | undefined = text("postgresDatabase");
  const clickhouseDatabase: string | undefined = text("clickhouseDatabase");
  const clickhouseNotRestored: string | undefined = text(
    "clickhouseNotRestored",
  );
  const seconds: JSONValue | undefined =
    value[BACKUP_DRILL_RESTORE_SECONDS_KEY];

  if (postgresDatabase) {
    state.postgresDatabase = postgresDatabase;
  }
  if (clickhouseDatabase) {
    state.clickhouseDatabase = clickhouseDatabase;
  }
  if (clickhouseNotRestored) {
    state.clickhouseNotRestored = clickhouseNotRestored;
  }
  if (typeof seconds === "number" && Number.isSafeInteger(seconds)) {
    state.restoreSeconds = seconds;
  }
  if (value[BACKUP_DRILL_COULD_NOT_RUN_KEY] === true) {
    state.couldNotRun = true;
  }

  return state;
}

/*
 * The runnerState of a drill whose worker stopped half way, once the next
 * tick dealt with it: it could not run, and the scratch databases it names
 * are gone when they were dropped (isCleanedUp), and named when they could
 * not be, for whoever drops them by hand.
 */
export function getInterruptedDrillState(data: {
  runnerState: JSONObject | undefined | null;
  isCleanedUp: boolean;
}): JSONObject {
  const state: RestoreDrillState = readRestoreDrillState(data.runnerState);

  if (data.isCleanedUp) {
    delete state.postgresDatabase;
    delete state.clickhouseDatabase;
  }

  state.couldNotRun = true;

  return JSON.parse(JSON.stringify(state)) as JSONObject;
}

// "12.3 GB", "450 MB", "12 KB": the sizes a drill's messages give.
function describeSize(bytes: number): string {
  const kilobyte: number = 1024;
  const megabyte: number = 1024 * kilobyte;
  const gigabyte: number = 1024 * megabyte;

  if (bytes >= gigabyte) {
    return `${(bytes / gigabyte).toFixed(1)} GB`;
  }

  if (bytes >= megabyte) {
    return `${Math.round(bytes / megabyte)} MB`;
  }

  if (bytes >= kilobyte) {
    return `${Math.round(bytes / kilobyte)} KB`;
  }

  return `${bytes} bytes`;
}

const COUNTED: Array<{
  key: keyof BackupPostgresCounts;
  one: string;
  many: string;
}> = [
  { key: "projects", one: "project", many: "projects" },
  { key: "users", one: "user", many: "users" },
  { key: "monitors", one: "monitor", many: "monitors" },
  { key: "statusPages", one: "status page", many: "status pages" },
];

function describeCount(
  count: number,
  item: { one: string; many: string },
): string {
  return `${count} ${count === 1 ? item.one : item.many}`;
}

/*
 * The restored copy's counts against the backup's, which were read just
 * before pg_dump took its snapshot: what was made or deleted in between
 * moves them a little, and is said, not failed. A kind the backup counted
 * that the copy lacks, or holds none of where the backup held some, did not
 * restore: that fails the drill.
 */
export function compareRestoredCounts(data: {
  restored: BackupPostgresCounts;
  backup: BackupPostgresCounts | undefined;
}): { problem: string | null; message: string } {
  const restored: Array<string> = [];
  const differences: Array<string> = [];
  const missing: Array<string> = [];

  for (const item of COUNTED) {
    const restoredCount: number | undefined = data.restored[item.key];
    const backupCount: number | undefined = data.backup?.[item.key];

    if (restoredCount !== undefined) {
      restored.push(describeCount(restoredCount, item));
    }

    if (backupCount === undefined) {
      continue;
    }

    if (
      restoredCount === undefined ||
      (restoredCount === 0 && backupCount > 0)
    ) {
      missing.push(describeCount(backupCount, item));
    } else if (restoredCount !== backupCount) {
      differences.push(describeCount(backupCount, item));
    }
  }

  const holds: string = restored.length
    ? `The restored copy holds ${restored.join(", ")}.`
    : "The restored copy holds none of the records OneUptime counts.";

  if (missing.length > 0) {
    return {
      problem: `The PostgreSQL backup restored, but not its data: the backup held ${missing.join(", ")}. ${holds}`,
      message: holds,
    };
  }

  return {
    problem: null,
    message:
      differences.length > 0
        ? `${holds} The backup counted ${differences.join(", ")} just before pg_dump started: what changed in between.`
        : holds,
  };
}

export interface RestoreDrillDependencies {
  backupRunner?: BackupRunner | undefined;
  now?: (() => Date) | undefined;
}

export default class RestoreDrill {
  private readonly backupRunner: BackupRunner;
  private readonly postgres: PostgresBackupEngine;
  private readonly clickhouse: ClickhouseBackupEngine;
  private readonly now: () => Date;

  public constructor(dependencies: RestoreDrillDependencies = {}) {
    this.backupRunner = dependencies.backupRunner || new BackupRunner();
    this.postgres = this.backupRunner.getPostgresEngine();
    this.clickhouse = this.backupRunner.getClickhouseEngine();
    this.now =
      dependencies.now ||
      ((): Date => {
        return OneUptimeDate.getCurrentDate();
      });
  }

  /*
   * The backup a drill restores: the newest that succeeded at the current
   * destination. Null when there is none yet.
   */
  public static async findBackupToDrill(
    destinationFingerprint: string,
  ): Promise<BackupRun | null> {
    return await BackupRunService.findOneBy({
      query: {
        kind: BackupRunKind.Backup,
        status: BackupRunStatus.Succeeded,
        destinationFingerprint: destinationFingerprint,
      },
      select: {
        _id: true,
        status: true,
        name: true,
        startedAt: true,
        destinationFingerprint: true,
        includesPostgres: true,
        includesClickhouse: true,
      },
      sort: { startedAt: SortOrder.Descending },
      props: { isRoot: true },
    });
  }

  private secondsSince(start: Date): number {
    return Math.max(
      0,
      Math.round((this.now().getTime() - start.getTime()) / 1000),
    );
  }

  /*
   * Runs the drill a row stands for. Never throws: the outcome is the
   * row's, and a failure is handed to onFailure (the notification).
   */
  public async run(data: {
    run: BackupRun;
    signal?: AbortSignal | undefined;
    onFailure?: ((error: string) => Promise<void>) | undefined;
  }): Promise<boolean> {
    const run: BackupRun = data.run;
    const identity: BackupRunIdentity = {
      id: run.id!,
      kind: BackupRunKind.Drill,
      trigger: run.trigger || BackupRunTrigger.Scheduled,
      includesPostgres: true,
      includesClickhouse: run.includesClickhouse === true,
      createdByUserId: run.createdByUserId,
    };
    const recorder: BackupRunRecorder = new BackupRunRecorder({
      identity,
      stepKeys: DRILL_STEP_KEYS,
      now: this.now,
    });
    const state: RestoreDrillState = readRestoreDrillState(run.runnerState);

    const saveState: () => Promise<void> = async (): Promise<void> => {
      await recorder.update({
        runnerState: JSON.parse(JSON.stringify(state)) as JSONObject,
      });
    };

    const throwIfStopped: () => Promise<void> = async (): Promise<void> => {
      if (data.signal?.aborted || (await recorder.isCancelRequested())) {
        throw new BackupRunCancelledError();
      }
    };

    try {
      await recorder.start({ runnerState: state as unknown as JSONObject });

      const setting: BackupSetting | null =
        await BackupSettingService.getSetting();

      if (!setting?.id) {
        throw new RestoreDrillCouldNotRunError(
          "Backups are not set up: there is no backup to restore. Set a destination in Settings > Backups.",
        );
      }

      const settings: BackupDestinationSettings =
        await BackupSettingService.getDestinationSettings(setting.id);
      const storage: BackupStorage =
        this.backupRunner.createStorageFor(settings);
      const folder: string = BackupSettingsUtil.getFolder(settings);

      // Check the backup.
      const checked: { backup: BackupRun; manifest: BackupManifest } =
        await recorder.runStep(BackupStepKey.CheckBackup, async () => {
          const backup: BackupRun | null = await RestoreDrill.findBackupToDrill(
            BackupSettingsUtil.getDestinationFingerprint(settings),
          );

          if (!backup?.name) {
            throw new RestoreDrillCouldNotRunError(
              "There is no backup at the destination to restore yet. The next drill runs on the schedule.",
            );
          }

          const preview: RestorePreview = await buildRestorePreview({
            backupRun: backup,
            settings,
            storage,
            postgres: this.postgres,
            clickhouse: this.clickhouse,
            includesPostgres: true,
            includesClickhouse: backup.includesClickhouse === true,
          });

          if (preview.problems.length > 0 || !preview.manifest) {
            throw new Error(
              preview.problems
                .map((problem: { message: string }): string => {
                  return problem.message;
                })
                .join(" ") || "The backup's manifest could not be read.",
            );
          }

          if (!preview.manifest.postgres) {
            throw new Error(
              "The newest backup holds no PostgreSQL dump to restore.",
            );
          }

          await recorder.update({
            restoredBackupRunId: backup.id!,
            manifest: preview.manifest as unknown as JSONObject,
            name: backup.name,
            location: storage.describeKey(`${folder}${backup.name}/`),
            destinationType: settings.type,
            destinationFingerprint:
              BackupSettingsUtil.getDestinationFingerprint(settings),
          });

          return {
            value: { backup, manifest: preview.manifest },
            message: `The newest backup, started ${new Date(backup.startedAt || this.now()).toISOString()}.`,
          };
        });

      await throwIfStopped();

      const short: string = identity.id
        .toString()
        .split("-")
        .join("")
        .slice(0, 8);
      const name: string = checked.backup.name!;
      let restoreSeconds: number = 0;

      // Restore PostgreSQL, into a scratch database.
      const postgresManifest: NonNullable<BackupManifest["postgres"]> =
        checked.manifest.postgres!;

      await recorder.runStep(BackupStepKey.RestorePostgres, async () => {
        const info: PostgresServerInfo = await this.postgres.getServerInfo();
        const database: string = getSuffixedDatabaseName(
          info.database,
          `_drill_${short}`,
        );

        state.postgresDatabase = database;
        await saveState();

        // No scratch database, no drill: that says nothing of the backup.
        try {
          if (await this.postgres.databaseExists(database)) {
            await this.postgres.dropDatabase(database);
          }

          await this.postgres.createDatabase({
            name: database,
            encoding: info.encoding,
          });
        } catch (error) {
          throw new RestoreDrillCouldNotRunError(
            `PostgreSQL did not make the scratch database ${database} to restore into: ${errorText(error)}. The user OneUptime connects as needs CREATEDB`,
          );
        }

        recorder.progress(BackupStepKey.RestorePostgres, {
          doneBytes: 0,
          totalBytes: postgresManifest.sizeInBytes,
        });

        const startedAt: Date = this.now();
        const download: BackupDownload = await storage.download(
          getBackupPostgresKey(folder, name),
        );
        let restored: { sha256: string; bytes: number };

        try {
          restored = await this.postgres.restoreInto({
            database,
            source: download.stream as Readable,
            archiveMajor:
              parseInt(postgresManifest.toolVersion, 10) || undefined,
            signal: data.signal,
            onProgress: (bytes: number): void => {
              recorder.progress(BackupStepKey.RestorePostgres, {
                doneBytes: bytes,
              });
            },
          });
        } catch (error) {
          if (data.signal?.aborted) {
            throw new BackupRunCancelledError();
          }

          throw new Error(
            `The newest backup did not restore: ${errorText(error)}`,
          );
        }

        if (restored.sha256 !== postgresManifest.sha256) {
          throw new Error(
            "The PostgreSQL dump at the destination does not match the checksum it was written with: it changed, or was damaged, after the backup.",
          );
        }

        restoreSeconds += this.secondsSince(startedAt);

        const contents: Awaited<
          ReturnType<PostgresBackupEngine["getContents"]>
        > = await this.postgres.getContents(database);
        const compared: { problem: string | null; message: string } =
          compareRestoredCounts({
            restored: contents.counts,
            backup: postgresManifest.counts,
          });

        if (compared.problem) {
          throw new Error(compared.problem);
        }

        // Dropped at once: the drill has what it came for.
        await this.postgres.dropDatabase(database);
        delete state.postgresDatabase;
        await saveState();

        return { value: undefined, message: compared.message };
      });

      await throwIfStopped();

      // Restore ClickHouse, into a scratch database, when there is room.
      const clickhouseManifest: BackupManifest["clickhouse"] =
        checked.backup.includesClickhouse === true
          ? checked.manifest.clickhouse
          : undefined;

      if (!clickhouseManifest) {
        await recorder.skipStep(
          BackupStepKey.RestoreClickhouse,
          "The backup holds no ClickHouse telemetry.",
        );
      } else {
        const room: string | null =
          await this.findClickhouseRoomProblem(clickhouseManifest);

        if (room) {
          state.clickhouseNotRestored = room;
          await saveState();
          await recorder.skipStep(BackupStepKey.RestoreClickhouse, room);
        } else {
          await recorder.runStep(BackupStepKey.RestoreClickhouse, async () => {
            const database: string = `${this.clickhouse.database}_drill_${short}`;
            const operationId: string = ObjectID.generate().toString();

            state.clickhouseDatabase = database;
            await saveState();

            try {
              await this.clickhouse.dropDatabase(database);
            } catch (error) {
              throw new RestoreDrillCouldNotRunError(
                `ClickHouse did not clear the scratch database ${database} to restore into: ${errorText(error)}`,
              );
            }

            recorder.progress(BackupStepKey.RestoreClickhouse, {
              doneBytes: 0,
              totalBytes: clickhouseManifest.sizeInBytes,
              totalFiles: clickhouseManifest.fileCount,
            });

            const startedAt: Date = this.now();

            try {
              await this.clickhouse.startRestore({
                settings,
                folderKey: getBackupClickhouseFolderKey(folder, name),
                id: operationId,
                sourceDatabase: clickhouseManifest.database,
                asDatabase: database,
              });

              await this.clickhouse.waitFor({
                id: operationId,
                shouldStop: (): boolean => {
                  return Boolean(data.signal?.aborted);
                },
                onProgress: (status: ClickhouseBackupStatus): void => {
                  recorder.progress(BackupStepKey.RestoreClickhouse, {
                    ...(status.bytesRead > 0
                      ? { doneBytes: status.bytesRead }
                      : {}),
                    ...(status.filesRead > 0
                      ? { doneFiles: status.filesRead }
                      : {}),
                  });
                },
              });
            } catch (error) {
              if (data.signal?.aborted) {
                throw new BackupRunCancelledError();
              }

              throw new Error(
                `The newest backup's ClickHouse telemetry did not restore: ${errorText(error)}`,
              );
            }

            restoreSeconds += this.secondsSince(startedAt);

            // Nothing writes into the copy: its views would only follow the live data's.
            await this.clickhouse.dropMaterializedViews(database);

            const tables: number = await this.clickhouse.countTables(database);
            const rows: number = await this.clickhouse.countRows(database);

            if (tables === 0) {
              throw new Error(
                "ClickHouse restored the backup, but no table came back.",
              );
            }

            await this.clickhouse.dropDatabase(database);
            delete state.clickhouseDatabase;
            await saveState();

            return {
              value: undefined,
              message: `The restored copy holds ${tables} table${tables === 1 ? "" : "s"} and ${rows} row${rows === 1 ? "" : "s"}.`,
            };
          });
        }
      }

      state.restoreSeconds = restoreSeconds;
      await saveState();

      // Clean up: anything a step left.
      await recorder.runStep(BackupStepKey.CleanUp, async () => {
        const dropped: Array<string> = await this.cleanUp(state);

        return {
          value: undefined,
          message:
            dropped.length > 0
              ? `Dropped ${dropped.join(", ")}.`
              : "The scratch databases were dropped as each restore finished.",
        };
      });

      await recorder.finish(BackupRunStatus.Succeeded, {
        runnerState: JSON.parse(JSON.stringify(state)) as JSONObject,
      });

      return true;
    } catch (error) {
      const isCancelled: boolean = error instanceof BackupRunCancelledError;

      // Stopped by OneUptime, or before it could try the backup: it proves nothing either way.
      if (
        error instanceof RestoreDrillCouldNotRunError ||
        (isCancelled && data.signal?.aborted)
      ) {
        state.couldNotRun = true;
      }

      const cleaned: string = await this.cleanUp(state)
        .then((dropped: Array<string>): string => {
          return dropped.length > 0
            ? "Its scratch databases were dropped; nothing OneUptime uses was changed."
            : "Nothing OneUptime uses was changed.";
        })
        .catch((cleanupError: unknown): string => {
          return `Dropping its scratch databases failed too (${errorText(cleanupError)}): drop ${[
            state.postgresDatabase,
            state.clickhouseDatabase,
          ]
            .filter(Boolean)
            .join(" and ")} by hand. Nothing OneUptime uses was changed.`;
        });
      const message: string = [
        isCancelled
          ? data.signal?.aborted
            ? "OneUptime stopped while the restore drill ran (it may have been restarted)."
            : "The restore drill was cancelled."
          : `${errorText(error)}.`,
        cleaned,
      ].join(" ");

      await recorder.finish(
        isCancelled && !data.signal?.aborted
          ? BackupRunStatus.Cancelled
          : BackupRunStatus.Failed,
        {
          error: message,
          runnerState: JSON.parse(JSON.stringify(state)) as JSONObject,
        },
      );

      if (!isCancelled && data.onFailure) {
        await data.onFailure(message).catch((notifyError: unknown) => {
          logger.warn(
            `Backups: could not tell the master admins a restore drill failed: ${errorText(notifyError)}`,
          );
        });
      }

      return false;
    }
  }

  /*
   * Why ClickHouse is not restored this time, or null when its disk has
   * room: a restore beside the live data needs about the backup's size,
   * and a disk that fills stops ClickHouse - the drill never risks it. A
   * free space that cannot be read is said too, not taken for room.
   */
  private async findClickhouseRoomProblem(
    manifest: NonNullable<BackupManifest["clickhouse"]>,
  ): Promise<string | null> {
    const needed: number = Math.ceil(
      manifest.sizeInBytes * RESTORE_DRILL_CLICKHOUSE_ROOM_FACTOR,
    );
    let free: number;

    try {
      free = await this.clickhouse.getFreeSpaceInBytes();
    } catch (error) {
      return `Not restored: ClickHouse's free disk space could not be read (${errorText(error)}). PostgreSQL was restored and checked.`;
    }

    if (free >= needed) {
      return null;
    }

    return `Not restored: ClickHouse has ${describeSize(free)} free, and restoring this backup beside the live data needs about ${describeSize(needed)}. PostgreSQL was restored and checked.`;
  }

  /*
   * Drops the scratch databases a drill made, as far as its state says it
   * made them. Answers their names. Throws when one cannot be dropped.
   */
  public async cleanUp(state: RestoreDrillState): Promise<Array<string>> {
    const dropped: Array<string> = [];

    if (state.postgresDatabase) {
      await this.postgres.dropDatabase(state.postgresDatabase);
      dropped.push(state.postgresDatabase);
      delete state.postgresDatabase;
    }

    if (state.clickhouseDatabase) {
      await this.clickhouse.dropDatabase(state.clickhouseDatabase);
      dropped.push(state.clickhouseDatabase);
      delete state.clickhouseDatabase;
    }

    return dropped;
  }

  /*
   * A drill whose worker stopped (its heartbeat did): its scratch databases
   * dropped, then failed with what happened. It does not run again: the
   * next one is a week later.
   */
  public async recoverInterrupted(run: BackupRun): Promise<string> {
    const state: RestoreDrillState = readRestoreDrillState(run.runnerState);
    const dropped: Array<string> = await this.cleanUp(state);

    return [
      "OneUptime stopped while the restore drill ran (it may have been restarted).",
      dropped.length > 0
        ? `Its scratch databases were dropped (${dropped.join(", ")}); nothing OneUptime uses was changed.`
        : "Nothing OneUptime uses was changed.",
      "The next drill runs on the schedule.",
    ].join(" ");
  }
}
