import { Client, ClientConfig } from "pg";
import {
  DatabaseHost,
  DatabaseName,
  DatabasePort,
  DatabaseRejectUnauthorized,
  DatabaseSslCa,
  DatabaseSslCert,
  DatabaseSslKey,
  DatabaseUsername,
  ShouldDatabaseSslEnable,
} from "../../EnvironmentConfig";
import PostgresPassword, { PostgresPasswordOption } from "./PostgresPassword";
import PostgresTlsVerification from "./PostgresTlsVerification";

/*
 * One connection of its own to OneUptime's PostgreSQL server, outside the
 * app's pool - to a database the pool does not use, or for statements the
 * pool must not run: what the Enterprise Edition's backups ask before a
 * dump (the server's version, the database's size and encoding, whether
 * the user may create databases), and what a restore does on the server's
 * maintenance database (create the database it restores into, then switch
 * the two over by renaming them, which no connection to either may watch);
 * and a statement that may run longer than the pool lets one: the
 * ShownImages:RecordMissedDuringUpgrade job's read of a whole table
 * (Utils/File/ShownImagesMissedDuringUpgrade), which the pool's client
 * would give up on after DATABASE_QUERY_TIMEOUT_MS.
 *
 * The same host, port, user, password and TLS settings as the app's pool
 * (DATABASE_*), so it reaches exactly the server the app does. It is never
 * pooled: every use opens one connection and closes it.
 *
 * The app's own target carries the password as the pool does: with
 * DATABASE_PASSWORD_FILE, a function that reads the file (PostgresPassword).
 * A target outlives a rotation - the backup engine makes its own once, when
 * it is created, and keeps it for as long as the process runs - so each
 * connection opened to it, and each pg_dump or pg_restore started for it
 * (getPassword), logs in with the password the file holds then.
 */

// How a use names its connection to Postgres, and how long it waits for a statement.
export interface PostgresAdminConnectionOptions {
  // The connection's application_name: "oneuptime-backup" when not given.
  applicationName?: string | undefined;
  /*
   * How long the client waits for a statement's answer before it gives up,
   * in ms: a backstop for a connection that has gone silent, longer than the
   * statement timeout the use sets on Postgres. Unset: it waits as long as
   * the statement takes.
   */
  queryTimeoutInMs?: number | undefined;
}

// How a connection names itself when its use does not say.
export const DEFAULT_APPLICATION_NAME: string = "oneuptime-backup";

export interface PostgresConnectionTarget {
  host: string;
  port: number;
  user: string;
  // The password, or what reads the current one (PostgresPasswordOption).
  password: PostgresPasswordOption;
  database: string;
  ssl?:
    | {
        rejectUnauthorized: boolean;
        ca?: string | undefined;
        key?: string | undefined;
        cert?: string | undefined;
        // The IP address the certificate is checked for (PostgresTlsVerification.withHost).
        host?: string | undefined;
      }
    | undefined;
}

export type PostgresRow = Record<string, unknown>;

export interface PostgresAdminClient {
  query: (sql: string, params?: Array<unknown>) => Promise<Array<PostgresRow>>;
}

// How long a connection may take to open before it counts as failed.
const CONNECT_TIMEOUT_IN_MS: number = 30 * 1000;

export default class PostgresAdminConnection {
  // The app's own server, user and TLS, on `database` (the app's database by default).
  public static getAppTarget(database?: string): PostgresConnectionTarget {
    const host: string = DatabaseHost.toString();

    return {
      host: host,
      port: DatabasePort.toNumber(),
      user: DatabaseUsername,
      /*
       * Read whenever a connection opens, not now: with
       * DATABASE_PASSWORD_FILE, a password rotated after the target was made.
       */
      password: PostgresPassword.forConnections(),
      database: database || DatabaseName,
      ...(ShouldDatabaseSslEnable
        ? {
            // Checked for the address connected to, when it is one (#12856).
            ssl: PostgresTlsVerification.withHost(
              {
                rejectUnauthorized: DatabaseRejectUnauthorized,
                ca: DatabaseSslCa,
                key: DatabaseSslKey,
                cert: DatabaseSslCert,
              },
              host,
            ),
          }
        : {}),
    };
  }

  // The password a connection to `target` logs in with now.
  public static getPassword(target: PostgresConnectionTarget): string {
    return typeof target.password === "function"
      ? target.password()
      : target.password;
  }

  // The same server and user, on another database.
  public static onDatabase(
    target: PostgresConnectionTarget,
    database: string,
  ): PostgresConnectionTarget {
    return { ...target, database };
  }

  /*
   * Opens one connection, hands it to `run`, and closes it whatever `run`
   * does. Parameters ($1, $2...) are passed separately, never spliced into
   * the statement.
   */
  public static async withClient<T>(
    target: PostgresConnectionTarget,
    run: (client: PostgresAdminClient) => Promise<T>,
    options?: PostgresAdminConnectionOptions,
  ): Promise<T> {
    const client: Client = new Client(this.getClientConfig(target, options));

    // A connection the server drops while idle must not crash the process.
    client.on("error", () => {
      // Surfaces on the next query, which fails.
    });

    await client.connect();

    try {
      return await run({
        query: async (
          sql: string,
          params?: Array<unknown>,
        ): Promise<Array<PostgresRow>> => {
          const result: { rows: Array<PostgresRow> } = await client.query(
            sql,
            params as Array<unknown> | undefined,
          );

          return result.rows;
        },
      });
    } finally {
      await client.end().catch(() => {
        // Already closed.
      });
    }
  }

  /*
   * How a connection to `target` is opened: named as its use says
   * ("oneuptime-backup" by default), and, when the use sets one, with the
   * client's own wait for each statement.
   */
  public static getClientConfig(
    target: PostgresConnectionTarget,
    options?: PostgresAdminConnectionOptions,
  ): ClientConfig {
    const queryTimeoutInMs: number | undefined = options?.queryTimeoutInMs;

    return {
      host: target.host,
      port: target.port,
      user: target.user,
      // A function is called by node-postgres when the server asks for it.
      password: target.password,
      database: target.database,
      application_name: options?.applicationName || DEFAULT_APPLICATION_NAME,
      connectionTimeoutMillis: CONNECT_TIMEOUT_IN_MS,
      ...(queryTimeoutInMs !== undefined &&
      Number.isFinite(queryTimeoutInMs) &&
      queryTimeoutInMs > 0
        ? { query_timeout: Math.floor(queryTimeoutInMs) }
        : {}),
      ...(target.ssl ? { ssl: target.ssl } : {}),
    };
  }

  // A PostgreSQL identifier, double-quoted: a database's name in a statement.
  public static quoteIdentifier(name: string): string {
    return `"${name.split('"').join('""')}"`;
  }
}
