import { translationKey } from "../Translator";
import { ServerInstallKind } from "../ServerSetup/ServerSetupChecklist";
import { InstallKindWords, getInstallKindWords } from "./InstallKindWords";

/*
 * WHY A DATASTORE DID NOT ANSWER (#12767).
 *
 * OneUptime Health pings PostgreSQL, ClickHouse and Valkey through the
 * connections the server holds. The answer was yes or no, and every no
 * read "check that it is running, and read its log": a changed password, a
 * host name that does not resolve, PostgreSQL's max_connections used up and
 * OneUptime's own pool held by slow queries each need another fix. The
 * doctor now keeps why the ping failed - the kind of error
 * (Server/Infrastructure/DatastoreFailure sorts it), its code and its first
 * line, without a secret or a connection string - and the finding says
 * what happened, with that line, and names the settings of this install
 * (InstallKindWords).
 *
 * The datastore's finding stays something to fix, whatever the reason.
 *
 * Pure, with no Node or browser APIs.
 */

// What kind of error a datastore's ping met: DatastoreFailureKind's, and the pool's.
export enum InstallationHealthDatastoreErrorKind {
  // Nothing listens at its host and port: ECONNREFUSED.
  Refused = "refused",
  // A timeout, a connection closed, a network that cannot be reached.
  Unreachable = "unreachable",
  // Its host name does not resolve: ENOTFOUND, EAI_AGAIN.
  HostNotFound = "host-not-found",
  // TLS could not be set up: a certificate, or TLS on one side only.
  Tls = "tls",
  // It turned down the user name or password: 28P01, 516, NOAUTH, WRONGPASS.
  Authentication = "authentication",
  // It has no database by the name OneUptime uses: 3D000, UNKNOWN_DATABASE.
  DatabaseMissing = "database-missing",
  /*
   * It has as many clients as it allows: PostgreSQL's 53300
   * (max_connections), ClickHouse's TOO_MANY_SIMULTANEOUS_QUERIES.
   */
  TooManyConnections = "too-many-connections",
  // It is starting up or recovering: 57P03, Valkey's LOADING.
  Starting = "starting",
  // It cannot write to its disk: PostgreSQL's 53100, Valkey's MISCONF.
  DiskFull = "disk-full",
  /*
   * PostgreSQL answers a connection of its own, while every connection of
   * OneUptime's pool is in use and the ping waited for one.
   */
  PoolExhausted = "pool-exhausted",
  // None of these: its line is said as it is.
  Unknown = "unknown",
}

// The datastores a ping reaches, as InstallationHealthCheck names them.
export enum InstallationHealthPingedDatastore {
  Postgres = "postgres",
  Clickhouse = "clickhouse",
  Valkey = "valkey",
  QueueValkey = "queue-valkey",
}

/*
 * OneUptime's pool of connections to PostgreSQL's primary, in the process
 * that answered (#12767): the connections it may open, those open and of
 * them idle, and the queries waiting for one - as the check began, and as
 * it ended.
 */
export interface InstallationHealthPostgresPool {
  max: number | null;
  total: number;
  idle: number;
  waitingAtStart: number;
  waiting: number;
}

// Whether queries waited for a connection both as the check began and as it ended.
export const isPostgresPoolExhausted: (
  pool: InstallationHealthPostgresPool | null | undefined,
) => boolean = (
  pool: InstallationHealthPostgresPool | null | undefined,
): boolean => {
  return Boolean(pool && pool.waitingAtStart > 0 && pool.waiting > 0);
};

/*
 * What a fix may name for each datastore, by what it sets: config.env's
 * names on Docker Compose, the Helm values on Kubernetes. Names only, which
 * read the same in every language. The standalone quickstart reads
 * config.env's names from the .env beside compose.quickstart.yml (#13059).
 */
interface DatastoreSettings {
  address: string;
  credentials: string;
  tls: string;
  database: string;
  // Its disk's size, where a value sets it.
  disk: string;
}

type DatastoreSettingsByInstall = Readonly<{
  [ServerInstallKind.DockerCompose]: DatastoreSettings;
  [ServerInstallKind.Kubernetes]: DatastoreSettings;
}>;

const VALKEY_SETTINGS: DatastoreSettingsByInstall = {
  [ServerInstallKind.DockerCompose]: {
    address: "VALKEY_HOST, VALKEY_PORT",
    credentials: "VALKEY_USERNAME, VALKEY_PASSWORD",
    tls: "VALKEY_TLS_ENABLED, VALKEY_TLS_CA, VALKEY_TLS_CERT, VALKEY_TLS_KEY",
    database: "VALKEY_DB",
    disk: "",
  },
  [ServerInstallKind.Kubernetes]: {
    address: "externalValkey.host, externalValkey.port",
    credentials:
      "valkey.auth.password, externalValkey.username, externalValkey.password, externalValkey.existingSecret",
    tls: "externalValkey.tls.enabled, externalValkey.tls.ca, externalValkey.tls.cert, externalValkey.tls.key",
    database: "externalValkey.database",
    disk: "valkey.master.persistence.size",
  },
};

export const INSTALLATION_HEALTH_DATASTORE_SETTINGS: Readonly<
  Record<InstallationHealthPingedDatastore, DatastoreSettingsByInstall>
> = {
  [InstallationHealthPingedDatastore.Postgres]: {
    [ServerInstallKind.DockerCompose]: {
      address: "DATABASE_HOST, DATABASE_PORT",
      credentials: "DATABASE_USERNAME, DATABASE_PASSWORD",
      tls: "DATABASE_SSL_ENABLED, DATABASE_SSL_CA, DATABASE_SSL_CERT, DATABASE_SSL_KEY, DATABASE_SSL_REJECT_UNAUTHORIZED",
      database: "DATABASE_NAME",
      disk: "",
    },
    [ServerInstallKind.Kubernetes]: {
      address: "externalPostgres.host, externalPostgres.port",
      credentials:
        "postgresql.auth.postgresPassword, externalPostgres.username, externalPostgres.password, externalPostgres.existingSecret",
      tls: "externalPostgres.ssl.enabled, externalPostgres.ssl.verify, externalPostgres.ssl.ca, externalPostgres.ssl.cert, externalPostgres.ssl.key",
      database: "externalPostgres.database",
      disk: "postgresql.primary.persistence.size",
    },
  },
  [InstallationHealthPingedDatastore.Clickhouse]: {
    [ServerInstallKind.DockerCompose]: {
      address: "CLICKHOUSE_HOST, CLICKHOUSE_PORT",
      credentials: "CLICKHOUSE_USER, CLICKHOUSE_PASSWORD",
      tls: "CLICKHOUSE_IS_HOST_HTTPS, CLICKHOUSE_TLS_ENABLED, CLICKHOUSE_TLS_CA, CLICKHOUSE_TLS_CERT, CLICKHOUSE_TLS_KEY",
      database: "CLICKHOUSE_DATABASE",
      disk: "",
    },
    [ServerInstallKind.Kubernetes]: {
      address: "externalClickhouse.host, externalClickhouse.port",
      credentials:
        "clickhouse.auth.password, externalClickhouse.username, externalClickhouse.password, externalClickhouse.existingSecret",
      tls: "externalClickhouse.isHostHttps, externalClickhouse.tls.enabled, externalClickhouse.tls.ca, externalClickhouse.tls.cert, externalClickhouse.tls.key",
      database: "externalClickhouse.database",
      disk: "clickhouse.persistence.size",
    },
  },
  [InstallationHealthPingedDatastore.Valkey]: VALKEY_SETTINGS,
  // The queues' own Valkey, where VALKEY_QUEUE_HOST sets one.
  [InstallationHealthPingedDatastore.QueueValkey]: {
    [ServerInstallKind.DockerCompose]: {
      ...VALKEY_SETTINGS[ServerInstallKind.DockerCompose],
      address: "VALKEY_QUEUE_HOST, VALKEY_QUEUE_PORT",
      credentials: "VALKEY_QUEUE_USERNAME, VALKEY_QUEUE_PASSWORD",
      database: "VALKEY_QUEUE_DB",
    },
    [ServerInstallKind.Kubernetes]: {
      ...VALKEY_SETTINGS[ServerInstallKind.Kubernetes],
      address: "externalValkey.queue.host, externalValkey.queue.port",
      credentials:
        "externalValkey.queue.username, externalValkey.queue.password, externalValkey.queue.existingSecret",
      database: "externalValkey.queue.database",
    },
  },
};

// The settings a kind of error is fixed with, where one is.
const SETTINGS_OF_KIND: Readonly<
  Partial<Record<InstallationHealthDatastoreErrorKind, keyof DatastoreSettings>>
> = {
  [InstallationHealthDatastoreErrorKind.Refused]: "address",
  [InstallationHealthDatastoreErrorKind.HostNotFound]: "address",
  [InstallationHealthDatastoreErrorKind.Tls]: "tls",
  [InstallationHealthDatastoreErrorKind.Authentication]: "credentials",
  [InstallationHealthDatastoreErrorKind.DatabaseMissing]: "database",
  [InstallationHealthDatastoreErrorKind.DiskFull]: "disk",
};

/*
 * What happened, by kind: {{datastore}} is the datastore's name, {{error}}
 * the first line of its error.
 */
export const INSTALLATION_HEALTH_DATASTORE_ERROR_WORDS: Readonly<
  Record<
    Exclude<
      InstallationHealthDatastoreErrorKind,
      InstallationHealthDatastoreErrorKind.PoolExhausted
    >,
    string
  >
> = {
  [InstallationHealthDatastoreErrorKind.Refused]: translationKey(
    "{{datastore}} refused the connection: nothing listens at the address OneUptime connects to ({{error}}).",
  ),
  [InstallationHealthDatastoreErrorKind.Unreachable]: translationKey(
    "OneUptime cannot reach {{datastore}} ({{error}}).",
  ),
  [InstallationHealthDatastoreErrorKind.HostNotFound]: translationKey(
    "OneUptime cannot find {{datastore}}: its host name does not resolve ({{error}}).",
  ),
  [InstallationHealthDatastoreErrorKind.Tls]: translationKey(
    "OneUptime could not set up TLS with {{datastore}} ({{error}}).",
  ),
  [InstallationHealthDatastoreErrorKind.Authentication]: translationKey(
    "{{datastore}} authentication failed: it turned down the user name or password OneUptime connects with ({{error}}).",
  ),
  [InstallationHealthDatastoreErrorKind.DatabaseMissing]: translationKey(
    "{{datastore}} has no database by the name OneUptime connects to ({{error}}).",
  ),
  [InstallationHealthDatastoreErrorKind.TooManyConnections]: translationKey(
    "{{datastore}} turned OneUptime away because it has all the clients it allows ({{error}}).",
  ),
  [InstallationHealthDatastoreErrorKind.Starting]: translationKey(
    "{{datastore}} is starting up or recovering, and takes no queries yet ({{error}}).",
  ),
  [InstallationHealthDatastoreErrorKind.DiskFull]: translationKey(
    "{{datastore}} refuses writes because it cannot write to its disk ({{error}}).",
  ),
  [InstallationHealthDatastoreErrorKind.Unknown]: translationKey(
    "{{datastore}} did not answer: {{error}}.",
  ),
};

/*
 * OneUptime's own pool, full while PostgreSQL answers (#12767): the ping
 * waited for a connection, and a connection of the doctor's own was
 * answered. {{max}} is how many this process may open.
 */
export const INSTALLATION_HEALTH_POSTGRES_POOL_FULL_WORDS: Readonly<{
  withMax: string;
  withoutMax: string;
}> = {
  withMax: translationKey(
    "OneUptime's pool is full while PostgreSQL answers: all {{max}} connections this process may open are in use, so its queries wait for one and fail.",
  ),
  withoutMax: translationKey(
    "OneUptime's pool is full while PostgreSQL answers: every connection this process may open is in use, so its queries wait for one and fail.",
  ),
};

/*
 * Where to look when the pool is full, and what to raise if OneUptime
 * needs more: the same for the Fix above and for postgres-pool-exhausted.
 */
export const INSTALLATION_HEALTH_POSTGRES_POOL_FIX: Readonly<{
  both: string;
  byInstallKind: InstallKindWords;
}> = {
  both: translationKey(
    "Find what holds them: OneUptime Health's PostgreSQL lock waits and long transactions name the sessions in their way. If OneUptime needs more connections, raise DATABASE_MAX_OPEN_CONNECTIONS in config.env, or deployment.databaseMaxOpenConnections in the Helm values, within PostgreSQL's max_connections.",
  ),
  byInstallKind: {
    [ServerInstallKind.DockerCompose]: translationKey(
      "Find what holds them: OneUptime Health's PostgreSQL lock waits and long transactions name the sessions in their way. If OneUptime needs more connections, raise DATABASE_MAX_OPEN_CONNECTIONS in config.env, within PostgreSQL's max_connections (POSTGRES_MAX_CONNECTIONS), then run npm start.",
    ),
    [ServerInstallKind.Kubernetes]: translationKey(
      "Find what holds them: OneUptime Health's PostgreSQL lock waits and long transactions name the sessions in their way. If OneUptime needs more connections, raise deployment.databaseMaxOpenConnections, or the component's own databaseMaxOpenConnections, in your Helm values, within PostgreSQL's max_connections, then run helm upgrade.",
    ),
    [ServerInstallKind.DockerComposeQuickstart]: translationKey(
      "Find what holds them: OneUptime Health's PostgreSQL lock waits and long transactions name the sessions in their way. If OneUptime needs more connections, raise DATABASE_MAX_OPEN_CONNECTIONS in .env beside compose.quickstart.yml, within PostgreSQL's max_connections (POSTGRES_MAX_CONNECTIONS), then run docker compose -f compose.quickstart.yml up -d.",
    ),
  },
};

/*
 * A full disk on Docker Compose: the server's own, where Docker keeps the
 * datastore's volume. The standalone quickstart keeps its datastores in
 * volumes on the server's disk too, so it reads the same words.
 */
const DISK_FULL_FIX_ON_DOCKER_COMPOSE: string = translationKey(
  "Free space on this host's disk, where Docker keeps the {{datastore}} volume (docker system df shows what Docker holds), and read its log for what it could not write.",
);

/*
 * What to do, by kind, on each install: {{datastore}} is its name,
 * {{settings}} the settings that kind is fixed with (on a server that
 * cannot tell how it was installed, both installs' with where each is
 * set). A kind with no entry - Unknown - keeps its datastore's own fix.
 *
 * The standalone quickstart (#13059) runs its datastores as its postgres,
 * clickhouse and valkey services, or uses ones of your own its .env points
 * at. A stopped one starts again with
 * `docker compose -f compose.quickstart.yml up -d`, and config.env's names
 * go in its .env. A password there reaches the app and the ingress through
 * the server-secrets volume, which they read only as they start: hence
 * `--force-recreate app ingress`, as the quickstart's doctor says of its key.
 */
export const INSTALLATION_HEALTH_DATASTORE_ERROR_FIXES: Readonly<
  Partial<
    Record<
      InstallationHealthDatastoreErrorKind,
      { both: string; byInstallKind?: InstallKindWords | undefined }
    >
  >
> = {
  [InstallationHealthDatastoreErrorKind.Refused]: {
    both: translationKey(
      "Check that {{datastore}} is running, and that {{settings}} give its address.",
    ),
    byInstallKind: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "Start {{datastore}} with npm start, which starts every OneUptime container that has stopped. If it runs elsewhere, set {{settings}} in config.env to its address, then run npm start.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "Check that the {{datastore}} pod is running and ready with kubectl get pods. If it runs outside the cluster, set {{settings}} in your Helm values to its address, then run helm upgrade.",
      ),
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Start {{datastore}} with docker compose -f compose.quickstart.yml up -d, which starts every OneUptime container that has stopped. If it runs elsewhere, set {{settings}} in .env beside compose.quickstart.yml to its address, then run docker compose -f compose.quickstart.yml up -d.",
      ),
    },
  },
  [InstallationHealthDatastoreErrorKind.HostNotFound]: {
    both: translationKey(
      "Check that {{settings}} give a host name that resolves, and that {{datastore}} is running.",
    ),
    byInstallKind: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "Set {{settings}} in config.env to a host name that resolves, then run npm start. A stopped container's name does not resolve either: npm start starts the {{datastore}} container if it has stopped.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "Set {{settings}} in your Helm values to a host name that resolves, then run helm upgrade. For the {{datastore}} the chart runs, check that its Service exists with kubectl get svc.",
      ),
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Set {{settings}} in .env beside compose.quickstart.yml to a host name that resolves, then run docker compose -f compose.quickstart.yml up -d. A stopped container's name does not resolve either: docker compose -f compose.quickstart.yml up -d starts the {{datastore}} container if it has stopped.",
      ),
    },
  },
  [InstallationHealthDatastoreErrorKind.Unreachable]: {
    both: translationKey(
      "Check that {{datastore}} is running and not overloaded, and that no firewall or network policy between it and OneUptime drops the connection.",
    ),
  },
  [InstallationHealthDatastoreErrorKind.Tls]: {
    both: translationKey(
      "Set {{settings}} to match {{datastore}}'s TLS: whether it takes TLS at all, and the certificate authority that signed its certificate.",
    ),
    byInstallKind: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "Set {{settings}} in config.env to match {{datastore}}'s TLS: whether it takes TLS at all, and the certificate authority that signed its certificate. Then run npm start.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "Set {{settings}} in your Helm values to match {{datastore}}'s TLS: whether it takes TLS at all, and the certificate authority that signed its certificate. Then run helm upgrade.",
      ),
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Set {{settings}} in .env beside compose.quickstart.yml to match {{datastore}}'s TLS: whether it takes TLS at all, and the certificate authority that signed its certificate. Then run docker compose -f compose.quickstart.yml up -d.",
      ),
    },
  },
  [InstallationHealthDatastoreErrorKind.Authentication]: {
    both: translationKey(
      "Set {{settings}} to the user name and password {{datastore}} holds, and restart OneUptime.",
    ),
    byInstallKind: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "Set {{settings}} in config.env to the user name and password {{datastore}} holds, then run npm start.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "Set {{settings}} in your Helm values to the user name and password {{datastore}} holds, then run helm upgrade.",
      ),
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Set {{settings}} in .env beside compose.quickstart.yml to the user name and password {{datastore}} holds, then run docker compose -f compose.quickstart.yml up -d --force-recreate app ingress.",
      ),
    },
  },
  [InstallationHealthDatastoreErrorKind.DatabaseMissing]: {
    both: translationKey(
      "Set {{settings}} to a database {{datastore}} has, or create that database.",
    ),
    byInstallKind: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "Set {{settings}} in config.env to a database {{datastore}} has, or create that database, then run npm start.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "Set {{settings}} in your Helm values to a database {{datastore}} has, or create that database, then run helm upgrade.",
      ),
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Set {{settings}} in .env beside compose.quickstart.yml to a database {{datastore}} has, or create that database, then run docker compose -f compose.quickstart.yml up -d.",
      ),
    },
  },
  [InstallationHealthDatastoreErrorKind.Starting]: {
    both: translationKey(
      "Wait for {{datastore}} to finish starting. If it has not within a few minutes, read its log: a recovery after a crash, or a standby catching up, takes time.",
    ),
  },
  [InstallationHealthDatastoreErrorKind.DiskFull]: {
    both: translationKey(
      "Free space on the disk {{datastore}} writes to, or move it to a larger one, and read its log for what it could not write.",
    ),
    byInstallKind: {
      [ServerInstallKind.DockerCompose]: DISK_FULL_FIX_ON_DOCKER_COMPOSE,
      [ServerInstallKind.Kubernetes]: translationKey(
        "Grow the {{datastore}} volume: raise {{settings}} in your Helm values, on a StorageClass that allows volume expansion, then run helm upgrade. Its log says what it could not write.",
      ),
      [ServerInstallKind.DockerComposeQuickstart]:
        DISK_FULL_FIX_ON_DOCKER_COMPOSE,
    },
  },
  [InstallationHealthDatastoreErrorKind.PoolExhausted]: {
    both: INSTALLATION_HEALTH_POSTGRES_POOL_FIX.both,
    byInstallKind: INSTALLATION_HEALTH_POSTGRES_POOL_FIX.byInstallKind,
  },
};

/*
 * What to do when a datastore has all the clients it allows: raise its
 * limit, or open fewer connections - each its own settings.
 */
const VALKEY_TOO_MANY_CLIENTS_FIX: { both: string } = {
  both: translationKey(
    "Find the client that holds {{datastore}}'s connections with CLIENT LIST, or raise its maxclients.",
  ),
};

export const INSTALLATION_HEALTH_DATASTORE_TOO_MANY_CLIENTS_FIXES: Readonly<
  Record<
    InstallationHealthPingedDatastore,
    { both: string; byInstallKind?: InstallKindWords | undefined }
  >
> = {
  [InstallationHealthPingedDatastore.Postgres]: {
    both: translationKey(
      "Raise PostgreSQL's max_connections, or lower the connections OneUptime opens: DATABASE_MAX_OPEN_CONNECTIONS in config.env, deployment.databaseMaxOpenConnections in the Helm values.",
    ),
    byInstallKind: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "Raise PostgreSQL's max_connections with POSTGRES_MAX_CONNECTIONS in config.env, or lower the connections each OneUptime container opens with DATABASE_MAX_OPEN_CONNECTIONS, then run npm start.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "Raise PostgreSQL's max_connections, in postgresql.primary.configuration for the PostgreSQL the chart runs, or lower the connections each pod opens with deployment.databaseMaxOpenConnections in your Helm values, then run helm upgrade.",
      ),
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Raise PostgreSQL's max_connections with POSTGRES_MAX_CONNECTIONS in .env beside compose.quickstart.yml, or lower the connections each OneUptime container opens with DATABASE_MAX_OPEN_CONNECTIONS, then run docker compose -f compose.quickstart.yml up -d.",
      ),
    },
  },
  [InstallationHealthPingedDatastore.Clickhouse]: {
    both: translationKey(
      "Raise ClickHouse's max_concurrent_queries, or lower the queries OneUptime runs at once: CLICKHOUSE_MAX_OPEN_CONNECTIONS in config.env, clickhouseMaxOpenConnections in the Helm values.",
    ),
    byInstallKind: {
      [ServerInstallKind.DockerCompose]: translationKey(
        "Raise ClickHouse's max_concurrent_queries with CLICKHOUSE_MAX_CONCURRENT_QUERIES in config.env, or lower the queries each OneUptime container runs at once with CLICKHOUSE_MAX_OPEN_CONNECTIONS, then run npm start.",
      ),
      [ServerInstallKind.Kubernetes]: translationKey(
        "Raise ClickHouse's max_concurrent_queries, in clickhouse.configuration for the ClickHouse the chart runs, or lower the queries each pod runs at once with each component's clickhouseMaxOpenConnections in your Helm values, then run helm upgrade.",
      ),
      [ServerInstallKind.DockerComposeQuickstart]: translationKey(
        "Raise ClickHouse's max_concurrent_queries with CLICKHOUSE_MAX_CONCURRENT_QUERIES in .env beside compose.quickstart.yml, or lower the queries each OneUptime container runs at once with CLICKHOUSE_MAX_OPEN_CONNECTIONS, then run docker compose -f compose.quickstart.yml up -d.",
      ),
    },
  },
  [InstallationHealthPingedDatastore.Valkey]: VALKEY_TOO_MANY_CLIENTS_FIX,
  [InstallationHealthPingedDatastore.QueueValkey]: VALKEY_TOO_MANY_CLIENTS_FIX,
};

// Every sentence above, for the Admin Dashboard's locales.
export const INSTALLATION_HEALTH_DATASTORE_ERROR_SENTENCES: ReadonlyArray<string> =
  Array.from(
    new Set<string>([
      ...Object.values(INSTALLATION_HEALTH_DATASTORE_ERROR_WORDS),
      INSTALLATION_HEALTH_POSTGRES_POOL_FULL_WORDS.withMax,
      INSTALLATION_HEALTH_POSTGRES_POOL_FULL_WORDS.withoutMax,
      ...[
        ...Object.values(INSTALLATION_HEALTH_DATASTORE_ERROR_FIXES),
        ...Object.values(INSTALLATION_HEALTH_DATASTORE_TOO_MANY_CLIENTS_FIXES),
      ].flatMap(
        (fix: {
          both: string;
          byInstallKind?: InstallKindWords | undefined;
        }): Array<string> => {
          return [
            fix.both,
            ...(fix.byInstallKind ? Object.values(fix.byInstallKind) : []),
          ];
        },
      ),
    ]),
  );

// A datastore's finding when its ping failed and why is known.
export interface InstallationHealthDatastoreErrorVerdict {
  words: string;
  fix: string;
  values: Record<string, string>;
}

export default class DatastoreErrorsUtil {
  /*
   * The settings a kind of error is fixed with on this install - both
   * installs', with where each is set, on a server that cannot tell - or
   * "" when it is fixed with none. The standalone quickstart's are
   * config.env's names, which it reads from its .env (#13059).
   */
  public static getSettings(data: {
    datastore: InstallationHealthPingedDatastore;
    kind: InstallationHealthDatastoreErrorKind;
    installKind: ServerInstallKind | null | undefined;
  }): string {
    const key: keyof DatastoreSettings | undefined =
      SETTINGS_OF_KIND[data.kind];

    if (!key) {
      return "";
    }

    const settings: DatastoreSettingsByInstall =
      INSTALLATION_HEALTH_DATASTORE_SETTINGS[data.datastore];

    if (data.installKind === ServerInstallKind.DockerComposeQuickstart) {
      return settings[ServerInstallKind.DockerCompose][key];
    }

    if (
      data.installKind === ServerInstallKind.DockerCompose ||
      data.installKind === ServerInstallKind.Kubernetes
    ) {
      return settings[data.installKind][key];
    }

    const compose: string = settings[ServerInstallKind.DockerCompose][key];
    const kubernetes: string = settings[ServerInstallKind.Kubernetes][key];

    return [
      compose ? `${compose} (config.env)` : "",
      kubernetes ? `${kubernetes} (Helm)` : "",
    ]
      .filter(Boolean)
      .join("; ");
  }

  /*
   * What a datastore's finding says when its ping failed for a known
   * reason: what happened, with the error's first line, and the fix for
   * that reason on this install. Unknown keeps the datastore's own fix
   * (`unknownFix`). Null for a kind the datastore cannot meet: only
   * PostgreSQL has OneUptime's pool.
   */
  public static getVerdict(data: {
    datastore: InstallationHealthPingedDatastore;
    // The datastore's name, as its finding's title says it.
    name: string;
    kind: InstallationHealthDatastoreErrorKind;
    error: string;
    installKind: ServerInstallKind | null | undefined;
    unknownFix: string;
    pool?: InstallationHealthPostgresPool | null | undefined;
  }): InstallationHealthDatastoreErrorVerdict | null {
    // Without its own full stop: the sentence ends it.
    const error: string = data.error.trim().replace(/\.+$/, "") || "-";

    if (data.kind === InstallationHealthDatastoreErrorKind.PoolExhausted) {
      if (data.datastore !== InstallationHealthPingedDatastore.Postgres) {
        return null;
      }

      const max: number | null =
        typeof data.pool?.max === "number" &&
        Number.isFinite(data.pool.max) &&
        data.pool.max > 0
          ? data.pool.max
          : null;

      return {
        words:
          max === null
            ? INSTALLATION_HEALTH_POSTGRES_POOL_FULL_WORDS.withoutMax
            : INSTALLATION_HEALTH_POSTGRES_POOL_FULL_WORDS.withMax,
        fix: DatastoreErrorsUtil.getFix({
          datastore: data.datastore,
          kind: data.kind,
          installKind: data.installKind,
        }),
        values: max === null ? {} : { max: String(max) },
      };
    }

    const settings: string = DatastoreErrorsUtil.getSettings({
      datastore: data.datastore,
      kind: data.kind,
      installKind: data.installKind,
    });
    let fix: string = DatastoreErrorsUtil.getFix({
      datastore: data.datastore,
      kind: data.kind,
      installKind: data.installKind,
    });

    // A fix that names settings this install has none of: what was always said.
    if (!fix || (fix.includes("{{settings}}") && !settings)) {
      fix = data.unknownFix;
    }

    return {
      words: INSTALLATION_HEALTH_DATASTORE_ERROR_WORDS[data.kind],
      fix: fix,
      values: {
        datastore: data.name,
        error: error,
        ...(settings ? { settings: settings } : {}),
      },
    };
  }

  // The fix of a kind of error on this install, or "" for one with none of its own.
  public static getFix(data: {
    datastore: InstallationHealthPingedDatastore;
    kind: InstallationHealthDatastoreErrorKind;
    installKind: ServerInstallKind | null | undefined;
  }): string {
    const fix:
      | { both: string; byInstallKind?: InstallKindWords | undefined }
      | undefined =
      data.kind === InstallationHealthDatastoreErrorKind.TooManyConnections
        ? INSTALLATION_HEALTH_DATASTORE_TOO_MANY_CLIENTS_FIXES[data.datastore]
        : INSTALLATION_HEALTH_DATASTORE_ERROR_FIXES[data.kind];

    if (!fix) {
      return "";
    }

    return getInstallKindWords({
      installKind: data.installKind,
      both: fix.both,
      byInstallKind: fix.byInstallKind,
    });
  }

  // A kind read from facts: Unknown when it is none.
  public static readKind(value: unknown): InstallationHealthDatastoreErrorKind {
    return (
      Object.values(InstallationHealthDatastoreErrorKind) as Array<unknown>
    ).includes(value)
      ? (value as InstallationHealthDatastoreErrorKind)
      : InstallationHealthDatastoreErrorKind.Unknown;
  }
}
