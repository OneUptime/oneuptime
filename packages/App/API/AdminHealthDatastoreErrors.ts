import { MaxPostgresConnections } from "Common/Server/EnvironmentConfig";
import { Datastore } from "Common/Server/Infrastructure/DatastoreFailure";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import Redis from "Common/Server/Infrastructure/Redis";
import {
  DatastoreErrorReading,
  PostgresDoctorConnection,
  PostgresDoctorConnectionTimeoutError,
  PostgresPoolReading,
  getDatastoreErrorLine,
  isPostgresPoolFull,
  openPostgresDoctorConnection,
  readDatastoreError,
} from "Common/Server/Utils/InstanceHealth/DatastoreErrorReadings";
import { PostgresQuery } from "Common/Server/Utils/InstanceHealth/PostgresReadings";
import logger from "Common/Server/Utils/Logger";
import {
  InstallationHealthDatastoreErrorKind,
  InstallationHealthPostgresPool,
} from "Common/Types/InstallationHealth/DatastoreErrors";
import {
  InstallationHealthCheck,
  InstallationHealthDatastoreError,
} from "Common/Types/InstallationHealth/InstallationHealth";
import {
  INSTALLATION_HEALTH_PING_DEADLINE_IN_MS,
  InstallationHealthDatastore,
  InstallationHealthDeadlineError,
  InstallationHealthFailedPing,
} from "./AdminHealthReads";

/*
 * WHY EACH DATASTORE THAT DID NOT ANSWER THE DOCTOR DID NOT (#12767).
 *
 * getInstallationHealthFacts (AdminHealth.ts) makes one of these before the
 * pings. It reads OneUptime's pool of PostgreSQL connections, and while the
 * pool is full it opens a connection of the doctor's own outside it, beside
 * the pings and within their deadline. Once the pings have answered, each
 * that failed is kept with why:
 *
 *   - its error, sorted (Server/Utils/InstanceHealth/DatastoreErrorReadings);
 *   - PostgreSQL's ping, which waited for the full pool while the doctor's
 *     own connection was answered: OneUptime's pool is full while
 *     PostgreSQL answers. PostgreSQL's health is then read through that
 *     connection, so its lock waits and long transactions are named all the
 *     same; and when PostgreSQL turned that connection away, its error says
 *     why PostgreSQL does not answer;
 *   - Valkey's ping past its deadline while its client reconnects: the
 *     error the client last met, as a PING waits in its queue meanwhile.
 *
 * A ping past its deadline with nothing more known is kept as slow, as
 * before (#12760). The pool, as the check began and as it ended, is a fact:
 * queries that waited both times are postgres-pool-exhausted.
 */

// The doctor's own connection, opened beside the pings, answers before their deadline.
export const POSTGRES_DOCTOR_CONNECTION_TIMEOUT_IN_MS: number =
  INSTALLATION_HEALTH_PING_DEADLINE_IN_MS - 500;

// It is closed by then, should the answer not have closed it: past every read's deadline.
export const POSTGRES_DOCTOR_CONNECTION_LIFETIME_IN_MS: number = 15 * 1000;

// What the doctor reads of OneUptime's connections, beside the pings (#12767).
export interface InstallationHealthDatastoreErrorReaders {
  // OneUptime's pool of PostgreSQL connections in this process; null when it cannot be read.
  postgresPool?: (() => PostgresPoolReading | null) | undefined;
  // A connection of the doctor's own, outside that pool: it answers SELECT 1, or throws why not.
  postgresOutsidePool?: (() => Promise<PostgresDoctorConnection>) | undefined;
  // The error Valkey's client last met while it is not ready; null while it is.
  valkeyConnectionError?: (() => unknown) | undefined;
}

/*
 * This process's: the primary's pool, as PostgresDatabase reads it for its
 * gauges, the connection of the doctor's own to the server it connects to,
 * and the error Valkey's client last met.
 */
export const DEFAULT_DATASTORE_ERROR_READERS: Required<InstallationHealthDatastoreErrorReaders> =
  {
    postgresPool: (): PostgresPoolReading | null => {
      const primary:
        | { role: string; total: number; idle: number; waiting: number }
        | undefined = PostgresAppInstance.readPoolSnapshots().find(
        (snapshot: { role: string }): boolean => {
          return snapshot.role === "primary";
        },
      );

      return primary
        ? {
            max: MaxPostgresConnections,
            total: primary.total,
            idle: primary.idle,
            waiting: primary.waiting,
          }
        : null;
    },
    postgresOutsidePool: (): Promise<PostgresDoctorConnection> => {
      return openPostgresDoctorConnection({
        timeoutInMs: POSTGRES_DOCTOR_CONNECTION_TIMEOUT_IN_MS,
        closeAfterInMs: POSTGRES_DOCTOR_CONNECTION_LIFETIME_IN_MS,
      });
    },
    valkeyConnectionError: (): unknown => {
      return Redis.getConnectionError();
    },
  };

type OutsidePoolAnswer =
  | { connection: PostgresDoctorConnection }
  | { error: unknown };

export default class InstallationHealthDatastoreErrors {
  private readonly readers: InstallationHealthDatastoreErrorReaders;
  private readonly poolAtStart: PostgresPoolReading | null;
  private readonly outsidePoolAnswer: Promise<OutsidePoolAnswer> | null;
  private outsidePool: PostgresDoctorConnection | null = null;
  private readonly errors: Array<InstallationHealthDatastoreError> = [];

  // Before the pings: the pool, and PostgreSQL asked outside it while it is full.
  public constructor(readers: InstallationHealthDatastoreErrorReaders) {
    this.readers = readers;
    this.poolAtStart = this.readPool();
    this.outsidePoolAnswer =
      isPostgresPoolFull(this.poolAtStart) && readers.postgresOutsidePool
        ? this.askOutsidePool(readers.postgresOutsidePool)
        : null;
  }

  // Once the pings have answered: why each that failed did.
  public async afterPings(data: {
    failedPings: Array<InstallationHealthFailedPing>;
    isPostgresConnected: boolean;
  }): Promise<void> {
    const outside: OutsidePoolAnswer | null = this.outsidePoolAnswer
      ? await this.outsidePoolAnswer
      : null;

    if (outside && "connection" in outside) {
      if (data.isPostgresConnected) {
        // The pool had room after all: its health is read through it.
        void outside.connection.close();
      } else {
        this.outsidePool = outside.connection;
      }
    }

    for (const ping of data.failedPings) {
      const error: InstallationHealthDatastoreError | null = this.explain(
        ping,
        outside,
      );

      if (error) {
        this.errors.push(error);
      }
    }
  }

  // PostgreSQL, for its health: answering through the doctor's own connection while the pool is full.
  public postgresForHealth(
    postgres: InstallationHealthDatastore,
  ): InstallationHealthDatastore {
    return this.outsidePool
      ? { check: postgres.check, isAnswering: true }
      : postgres;
  }

  // PostgreSQL's health reader, handed the doctor's own connection while the pool is full.
  public postgresHealthRead<T>(
    read: ((query?: PostgresQuery) => Promise<T>) | undefined,
  ): (() => Promise<T>) | undefined {
    if (!read) {
      return undefined;
    }

    return (): Promise<T> => {
      const connection: PostgresDoctorConnection | null = this.outsidePool;

      return read(
        connection
          ? (sql: string): Promise<unknown> => {
              return connection.query(sql);
            }
          : undefined,
      );
    };
  }

  /*
   * The facts, once every read has answered: why each datastore did not
   * answer, and the pool as the check began and as it ended. The doctor's
   * own connection is closed.
   */
  public getFacts(): {
    datastoreErrors?: Array<InstallationHealthDatastoreError>;
    postgresPool?: InstallationHealthPostgresPool;
  } {
    const poolAtEnd: PostgresPoolReading | null = this.readPool();

    if (this.outsidePool) {
      const connection: PostgresDoctorConnection = this.outsidePool;

      this.outsidePool = null;
      void connection.close();
    }

    return {
      ...(this.errors.length > 0 ? { datastoreErrors: [...this.errors] } : {}),
      ...(this.poolAtStart && poolAtEnd
        ? {
            postgresPool: {
              max: poolAtEnd.max,
              total: poolAtEnd.total,
              idle: poolAtEnd.idle,
              waitingAtStart: this.poolAtStart.waiting,
              waiting: poolAtEnd.waiting,
            },
          }
        : {}),
    };
  }

  private explain(
    ping: InstallationHealthFailedPing,
    outside: OutsidePoolAnswer | null,
  ): InstallationHealthDatastoreError | null {
    const isSlow: boolean =
      ping.error instanceof InstallationHealthDeadlineError;

    switch (ping.check) {
      case InstallationHealthCheck.Postgres: {
        if (outside && "connection" in outside) {
          return {
            check: ping.check,
            kind: InstallationHealthDatastoreErrorKind.PoolExhausted,
            code: null,
            error: getDatastoreErrorLine(ping.error),
          };
        }

        // PostgreSQL turned the doctor's own connection away: that is why.
        if (
          outside &&
          "error" in outside &&
          !(outside.error instanceof PostgresDoctorConnectionTimeoutError)
        ) {
          return this.toError(ping.check, Datastore.Postgres, outside.error);
        }

        return isSlow
          ? null
          : this.toError(ping.check, Datastore.Postgres, ping.error);
      }
      case InstallationHealthCheck.Clickhouse:
        return isSlow
          ? null
          : this.toError(ping.check, Datastore.ClickHouse, ping.error);
      case InstallationHealthCheck.Valkey: {
        if (!isSlow) {
          return this.toError(ping.check, Datastore.Valkey, ping.error);
        }

        const connectionError: unknown = this.readValkeyConnectionError();

        return connectionError
          ? this.toError(ping.check, Datastore.Valkey, connectionError)
          : null;
      }
      case InstallationHealthCheck.QueueValkey:
        return isSlow
          ? null
          : this.toError(ping.check, Datastore.Valkey, ping.error);
      default:
        return null;
    }
  }

  private toError(
    check: InstallationHealthCheck,
    datastore: Datastore,
    error: unknown,
  ): InstallationHealthDatastoreError {
    const reading: DatastoreErrorReading = readDatastoreError(datastore, error);

    return {
      check: check,
      kind: reading.kind,
      code: reading.code,
      error: reading.error,
    };
  }

  private askOutsidePool(
    open: () => Promise<PostgresDoctorConnection>,
  ): Promise<OutsidePoolAnswer> {
    try {
      return open().then(
        (connection: PostgresDoctorConnection): OutsidePoolAnswer => {
          return { connection: connection };
        },
        (error: unknown): OutsidePoolAnswer => {
          logger.debug(
            "AdminHealth: PostgreSQL did not answer the doctor's own connection",
          );
          logger.debug(error);
          return { error: error };
        },
      );
    } catch (error) {
      return Promise.resolve({ error: error });
    }
  }

  private readPool(): PostgresPoolReading | null {
    if (!this.readers.postgresPool) {
      return null;
    }

    try {
      return this.readers.postgresPool();
    } catch (err) {
      logger.error("AdminHealth: could not read OneUptime's PostgreSQL pool");
      logger.error(err);
      return null;
    }
  }

  private readValkeyConnectionError(): unknown {
    if (!this.readers.valkeyConnectionError) {
      return null;
    }

    try {
      return this.readers.valkeyConnectionError();
    } catch (err) {
      logger.error("AdminHealth: could not read Valkey's connection error");
      logger.error(err);
      return null;
    }
  }
}
