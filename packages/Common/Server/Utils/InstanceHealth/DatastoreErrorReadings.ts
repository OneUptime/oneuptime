import { Client } from "pg";
import DatastoreFailures, {
  Datastore,
  DatastoreFailure,
  DatastoreFailureKind,
} from "../../Infrastructure/DatastoreFailure";
import PostgresAdminConnection, {
  PostgresConnectionTarget,
} from "../../Infrastructure/Postgres/PostgresAdminConnection";
import { InstallationHealthDatastoreErrorKind } from "../../../Types/InstallationHealth/DatastoreErrors";

/*
 * WHY A DATASTORE DID NOT ANSWER THE DOCTOR (#12767), read here and said by
 * OneUptime Health (Types/InstallationHealth/DatastoreErrors):
 *
 *   - readDatastoreError: the kind of a failed ping's error - sorted by
 *     DatastoreFailures, as a connection that fails at boot is - its code,
 *     and its first line, without a connection string or a secret;
 *   - isPostgresPoolFull: OneUptime's pool of connections to PostgreSQL,
 *     with a query waiting for one;
 *   - openPostgresDoctorConnection: one connection of the doctor's own,
 *     outside that pool, which tells a full pool from a PostgreSQL that
 *     does not answer - and, while the pool is full, reads PostgreSQL's
 *     health for the doctor.
 */

// How the doctor's own connection names itself in pg_stat_activity.
export const POSTGRES_DOCTOR_APPLICATION_NAME: string = "oneuptime-doctor";

// How long a statement of the doctor's own connection may run, in ms.
export const POSTGRES_DOCTOR_STATEMENT_TIMEOUT_IN_MS: number = 5 * 1000;

/*
 * node-postgres's own limit on opening the connection runs this much past
 * the doctor's: the doctor gives up first, and says it ran out of time
 * (PostgresDoctorConnectionTimeoutError); node-postgres's then closes a
 * socket still connecting, which ending the client cannot.
 */
const SOCKET_TIMEOUT_AFTER_DOCTOR_IN_MS: number = 1000;

// At most this much of an error's line is said: the log has the rest.
const MAX_ERROR_LINE_LENGTH: number = 300;

// The errors inside an error that are read for its message, at most.
const MAX_ERRORS_READ: number = 12;

const KINDS: Readonly<
  Record<DatastoreFailureKind, InstallationHealthDatastoreErrorKind>
> = {
  [DatastoreFailureKind.Refused]: InstallationHealthDatastoreErrorKind.Refused,
  [DatastoreFailureKind.Unreachable]:
    InstallationHealthDatastoreErrorKind.Unreachable,
  [DatastoreFailureKind.HostNotFound]:
    InstallationHealthDatastoreErrorKind.HostNotFound,
  [DatastoreFailureKind.Tls]: InstallationHealthDatastoreErrorKind.Tls,
  [DatastoreFailureKind.Authentication]:
    InstallationHealthDatastoreErrorKind.Authentication,
  [DatastoreFailureKind.DatabaseMissing]:
    InstallationHealthDatastoreErrorKind.DatabaseMissing,
  [DatastoreFailureKind.TooManyConnections]:
    InstallationHealthDatastoreErrorKind.TooManyConnections,
  [DatastoreFailureKind.Starting]:
    InstallationHealthDatastoreErrorKind.Starting,
  [DatastoreFailureKind.DiskFull]:
    InstallationHealthDatastoreErrorKind.DiskFull,
  [DatastoreFailureKind.Unknown]: InstallationHealthDatastoreErrorKind.Unknown,
};

/*
 * A URL that may carry a user, a password or a database's options: one of
 * a datastore's schemes, or any with a user in it. Said as none at all, so
 * no finding holds a connection string.
 */
const CONNECTION_STRING_PATTERN: RegExp =
  /\b(?:postgres(?:ql)?|redis|rediss|valkey|valkeys|clickhouse|clickhouses|mysql|mongodb(?:\+srv)?|amqps?):\/\/[^\s'"<>]*|\b[a-z][a-z0-9+.-]{0,31}:\/\/[^\s'"<>/@]*@[^\s'"<>]*/gi;

/*
 * A secret given as a setting - password=..., token: ... - or as a quoted
 * literal after PASSWORD, as SQL writes one. Not a word that only follows
 * one: "password authentication failed for user" is PostgreSQL's reason,
 * and holds no password (the support bundle's scrubber reads it as one).
 */
const SECRET_SETTING_PATTERN: RegExp =
  /\b(password|passwd|pwd|secret|token|api[-_]?key|access[-_]?key)(\s*[=:]\s*)("[^"]*"|'(?:[^']|'')*'|[^\s,;)]+)/gi;
const SECRET_LITERAL_PATTERN: RegExp =
  /\b(password)(\s+)('(?:[^']|'')*'|"[^"]*")/gi;

export const CONNECTION_STRING_REPLACEMENT: string = "[connection string]";
export const SECRET_REPLACEMENT: string = "***";

// What the doctor keeps of a ping's error.
export interface DatastoreErrorReading {
  kind: InstallationHealthDatastoreErrorKind;
  // The code it came with, when there is one: 28P01, WRONGPASS, ECONNREFUSED.
  code: string | null;
  // Its first line, without a connection string or a secret.
  error: string;
}

/*
 * OneUptime's pool of connections to PostgreSQL's primary, as
 * PostgresDatabase.readPoolSnapshots reads it, with how many it may open
 * (DATABASE_MAX_OPEN_CONNECTIONS).
 */
export interface PostgresPoolReading {
  max: number | null;
  total: number;
  idle: number;
  waiting: number;
}

// The doctor's own connection to PostgreSQL, outside OneUptime's pool.
export interface PostgresDoctorConnection {
  // The rows a statement answers, as the pool's query gives them.
  query: (sql: string) => Promise<Array<Record<string, unknown>>>;
  close: () => Promise<void>;
}

/*
 * The doctor's own connection did not answer within its time: no reason to
 * say, as the ping's slowness already says it.
 */
export class PostgresDoctorConnectionTimeoutError extends Error {
  public constructor(timeoutInMs: number) {
    super(
      `PostgreSQL did not answer a connection of the doctor's own within ${Math.max(1, Math.round(timeoutInMs / 1000))} seconds.`,
    );
    this.name = "PostgresDoctorConnectionTimeoutError";
  }
}

// An error's line without a connection string or a secret.
export const scrubDatastoreErrorLine: (line: string) => string = (
  line: string,
): string => {
  return line
    .replace(CONNECTION_STRING_PATTERN, CONNECTION_STRING_REPLACEMENT)
    .replace(
      SECRET_SETTING_PATTERN,
      (_match: string, name: string, separator: string): string => {
        return `${name}${separator}${SECRET_REPLACEMENT}`;
      },
    )
    .replace(
      SECRET_LITERAL_PATTERN,
      (_match: string, name: string, separator: string): string => {
        return `${name}${separator}${SECRET_REPLACEMENT}`;
      },
    );
};

/*
 * The first message an error carries - its own, or that of an error inside
 * it: a wrapping error's cause, TypeORM's driverError, the errors of an
 * AggregateError, whose own message Node leaves empty.
 */
const firstMessageOf: (error: unknown) => string = (error: unknown): string => {
  if (typeof error === "string") {
    return error;
  }

  const queue: Array<unknown> = [error];
  const seen: Set<unknown> = new Set<unknown>();
  let read: number = 0;

  while (queue.length > 0 && read < MAX_ERRORS_READ) {
    const next: unknown = queue.shift();

    if (!next || typeof next !== "object" || seen.has(next)) {
      continue;
    }

    seen.add(next);
    read++;

    const candidate: Record<string, unknown> = next as Record<string, unknown>;

    if (
      typeof candidate["message"] === "string" &&
      candidate["message"].trim()
    ) {
      return candidate["message"];
    }

    for (const inner of [
      candidate["cause"],
      candidate["driverError"],
      candidate["originalError"],
      candidate["error"],
    ]) {
      queue.push(inner);
    }

    if (Array.isArray(candidate["errors"])) {
      queue.push(...candidate["errors"]);
    }
  }

  return "";
};

// An error's first line, without a connection string or a secret, and cut short.
export const getDatastoreErrorLine: (error: unknown) => string = (
  error: unknown,
): string => {
  const line: string =
    firstMessageOf(error)
      .split(/\r?\n/)
      .map((part: string): string => {
        return part.trim();
      })
      .find((part: string): boolean => {
        return part.length > 0;
      }) || "";
  const scrubbed: string = scrubDatastoreErrorLine(line);

  return scrubbed.length > MAX_ERROR_LINE_LENGTH
    ? `${scrubbed.slice(0, MAX_ERROR_LINE_LENGTH - 1)}…`
    : scrubbed;
};

// Why a datastore's ping failed, from its error.
export const readDatastoreError: (
  datastore: Datastore,
  error: unknown,
) => DatastoreErrorReading = (
  datastore: Datastore,
  error: unknown,
): DatastoreErrorReading => {
  const failure: DatastoreFailure = DatastoreFailures.classify(
    datastore,
    error,
  );

  return {
    kind: KINDS[failure.kind] || InstallationHealthDatastoreErrorKind.Unknown,
    code: failure.code ? scrubDatastoreErrorLine(failure.code) : null,
    error: getDatastoreErrorLine(error) || failure.reason,
  };
};

/*
 * Whether every connection of the pool is in use: a query waits for one,
 * or as many are open as it may hold and none is idle.
 */
export const isPostgresPoolFull: (
  pool: PostgresPoolReading | null | undefined,
) => boolean = (pool: PostgresPoolReading | null | undefined): boolean => {
  if (!pool) {
    return false;
  }

  return (
    pool.waiting > 0 ||
    (pool.max !== null &&
      pool.max > 0 &&
      pool.total >= pool.max &&
      pool.idle === 0)
  );
};

/*
 * One connection of the doctor's own to the server OneUptime's pool
 * connects to (PostgresAdminConnection's target: the same host, user,
 * password and TLS), asked SELECT 1 within `timeoutInMs` all told. It
 * answers, or throws why not - PostgresDoctorConnectionTimeoutError when it
 * ran out of time. Its statements stop after
 * POSTGRES_DOCTOR_STATEMENT_TIMEOUT_IN_MS, and it closes itself after
 * `closeAfterInMs` should its user not.
 */
export const openPostgresDoctorConnection: (data: {
  timeoutInMs: number;
  closeAfterInMs: number;
  target?: PostgresConnectionTarget | undefined;
}) => Promise<PostgresDoctorConnection> = async (data: {
  timeoutInMs: number;
  closeAfterInMs: number;
  target?: PostgresConnectionTarget | undefined;
}): Promise<PostgresDoctorConnection> => {
  const target: PostgresConnectionTarget =
    data.target || PostgresAdminConnection.getAppTarget();
  const client: Client = new Client({
    ...PostgresAdminConnection.getClientConfig(target, {
      applicationName: POSTGRES_DOCTOR_APPLICATION_NAME,
      queryTimeoutInMs: POSTGRES_DOCTOR_STATEMENT_TIMEOUT_IN_MS + 1000,
    }),
    connectionTimeoutMillis:
      data.timeoutInMs + SOCKET_TIMEOUT_AFTER_DOCTOR_IN_MS,
    statement_timeout: POSTGRES_DOCTOR_STATEMENT_TIMEOUT_IN_MS,
  });
  let isClosed: boolean = false;

  const close: () => Promise<void> = async (): Promise<void> => {
    if (isClosed) {
      return;
    }

    isClosed = true;
    await client.end().catch(() => {
      // Already closed.
    });
  };

  // A connection the server drops must not crash the process.
  client.on("error", () => {
    // Surfaces on the next statement, which fails.
  });

  let timer: ReturnType<typeof setTimeout> | undefined = undefined;

  try {
    await Promise.race([
      (async (): Promise<void> => {
        await client.connect();
        await client.query("SELECT 1");
      })(),
      new Promise<void>(
        (_resolve: () => void, reject: (error: Error) => void) => {
          timer = setTimeout(() => {
            reject(new PostgresDoctorConnectionTimeoutError(data.timeoutInMs));
          }, data.timeoutInMs);
        },
      ),
    ]);
  } catch (err) {
    /*
     * Not waited for: a socket still connecting ends only when
     * node-postgres's own limit closes it, and the doctor's answer does not
     * wait for that.
     */
    void close();
    throw err;
  } finally {
    clearTimeout(timer);
  }

  // Closed should its user not: the doctor's answer never holds it longer.
  const closeTimer: ReturnType<typeof setTimeout> = setTimeout(() => {
    void close();
  }, data.closeAfterInMs);

  closeTimer.unref?.();

  return {
    query: async (sql: string): Promise<Array<Record<string, unknown>>> => {
      const result: { rows: Array<Record<string, unknown>> } =
        await client.query(sql);

      return result.rows;
    },
    close: async (): Promise<void> => {
      clearTimeout(closeTimer);
      await close();
    },
  };
};
