import DatastoreFailures, {
  Datastore,
  DatastoreFailureKind,
} from "../../Infrastructure/DatastoreFailure";
import Redis, { ClientType } from "../../Infrastructure/Redis";
import logger from "../Logger";
import { getDatastoreErrorLine } from "./DatastoreErrorReadings";
import PostgresDiskUtil, {
  InstallationHealthPostgresDiskFullWrite,
} from "../../../Types/InstallationHealth/PostgresDisk";

/*
 * THE LAST WRITE POSTGRESQL REFUSED FOR ITS DISK, FOR ONEUPTIME HEALTH TO
 * SAY (#12766).
 *
 * A full disk does not stop PostgreSQL answering at once: it refuses
 * writes (SQLSTATE 53100, "could not extend file ...: No space left on
 * device"), and stops only once it cannot write its WAL. The doctor's
 * SELECT 1 still goes through meanwhile, and once PostgreSQL has stopped
 * its ping says only that nothing listens: where the size of its volume is
 * not known, nothing said why OneUptime stopped saving.
 *
 * So a OneUptime process whose statement PostgreSQL refused for its disk
 * (PostgresQueryLogger) keeps when, and PostgreSQL's error, in one Valkey
 * key every pod's doctor reads: "PostgreSQL refused a write because its
 * disk is full", on any install, and, once PostgreSQL does not answer, in
 * its own finding. The key lasts DISK_FULL_WRITE_WINDOW_MS after the last
 * refusal, so the finding goes once writes go through again.
 *
 * Fire and forget, as TelemetryInsertRefusals is: never throws, never makes
 * a statement wait, and a Valkey it cannot reach keeps nothing.
 */

export const POSTGRES_DISK_FULL_WRITE_KEY: string =
  "oneuptime:postgres:disk-full-write";

// How long a refusal is said after the last one.
export const DISK_FULL_WRITE_WINDOW_MS: number = 10 * 60 * 1000;

/*
 * A process keeps a refusal at most this often, however many of its
 * statements are refused: while the disk is full, every write is.
 */
export const RECORD_INTERVAL_MS: number = 10_000;

// A doctor's read waits this long for Valkey at most.
const READ_TIMEOUT_MS: number = 1000;

export default class PostgresDiskFullWrites {
  // When this process last kept one; null when it has not.
  private static lastRecordedAtMs: number | null = null;

  /*
   * A statement PostgreSQL failed. Kept when it failed for PostgreSQL's
   * disk (DatastoreFailures' DiskFull: 53100, or "No space left on
   * device"); any other error does nothing.
   */
  public static record(data: {
    error: unknown;
    nowMs?: number | undefined;
  }): void {
    try {
      if (
        DatastoreFailures.classify(Datastore.Postgres, data.error).kind !==
        DatastoreFailureKind.DiskFull
      ) {
        return;
      }

      const now: number = data.nowMs ?? Date.now();

      if (
        this.lastRecordedAtMs !== null &&
        now - this.lastRecordedAtMs < RECORD_INTERVAL_MS
      ) {
        return;
      }

      const client: ClientType | null = Redis.getClient();

      if (!client || !Redis.isConnected()) {
        return;
      }

      this.lastRecordedAtMs = now;

      const write: InstallationHealthPostgresDiskFullWrite = {
        at: new Date(now).toISOString(),
        error: getDatastoreErrorLine(data.error),
      };

      client
        .set(
          POSTGRES_DISK_FULL_WRITE_KEY,
          JSON.stringify(write),
          "PX",
          DISK_FULL_WRITE_WINDOW_MS,
        )
        .catch((err: unknown) => {
          logger.debug(
            `PostgresDiskFullWrites: could not keep a write PostgreSQL refused for its disk: ${
              err instanceof Error ? err.message : String(err)
            }`,
          );
        });
    } catch (err) {
      // Never a reason for the statement's own error to change.
      logger.debug(
        `PostgresDiskFullWrites: could not keep a write PostgreSQL refused for its disk: ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
    }
  }

  /*
   * The last write PostgreSQL refused for its disk, within
   * DISK_FULL_WRITE_WINDOW_MS; null when there is none, or when Valkey
   * cannot be read, which says nothing either way.
   */
  public static async read(
    nowMs?: number | undefined,
  ): Promise<InstallationHealthPostgresDiskFullWrite | null> {
    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return null;
    }

    let value: string | null;
    let timer: ReturnType<typeof setTimeout> | undefined = undefined;

    try {
      value = await Promise.race([
        client.get(POSTGRES_DISK_FULL_WRITE_KEY),
        new Promise<never>(
          (_resolve: (value: never) => void, reject: (err: Error) => void) => {
            timer = setTimeout(() => {
              reject(new Error("Valkey did not answer in time"));
            }, READ_TIMEOUT_MS);
            timer.unref?.();
          },
        ),
      ]);
    } catch (err) {
      logger.debug(
        `PostgresDiskFullWrites: could not read the writes PostgreSQL refused for its disk: ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
      return null;
    } finally {
      if (timer) {
        clearTimeout(timer);
      }
    }

    const write: InstallationHealthPostgresDiskFullWrite | null =
      PostgresDiskFullWrites.parse(value);

    if (
      !write ||
      (nowMs ?? Date.now()) - Date.parse(write.at) > DISK_FULL_WRITE_WINDOW_MS
    ) {
      return null;
    }

    return write;
  }

  // What the key holds, read strictly: anything else is none.
  public static parse(
    value: string | null | undefined,
  ): InstallationHealthPostgresDiskFullWrite | null {
    if (!value) {
      return null;
    }

    let parsed: unknown = null;

    try {
      parsed = JSON.parse(value);
    } catch {
      return null;
    }

    if (!parsed || typeof parsed !== "object") {
      return null;
    }

    const error: unknown = (parsed as { error?: unknown }).error;

    return PostgresDiskUtil.readDiskFullWrite({
      at: (parsed as { at?: unknown }).at as string,
      error: typeof error === "string" ? error : "",
    });
  }

  // For tests.
  public static reset(): void {
    this.lastRecordedAtMs = null;
  }
}
