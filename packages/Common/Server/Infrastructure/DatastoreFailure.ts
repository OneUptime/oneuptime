/*
 * WHY A DATASTORE DID NOT ANSWER, IN WORDS SOMEONE CAN ACT ON (#12920).
 *
 * A PostgreSQL, Valkey or ClickHouse that is still starting, one that is
 * not there, one reached with a wrong password and one that needs TLS all
 * looked the same as the process started: a few silent retries, a stack
 * trace, and the process exited. Here a failed connection attempt is sorted
 * into what it is - refused, unreachable, an unknown host name, TLS,
 * authentication, a missing database, too many connections, still starting,
 * a full disk - and each comes with the setting to check (DatastoreWait
 * logs it, and OneUptime Health says it, #12767).
 *
 * It reads the codes the drivers give: the errno code of a socket that
 * failed, PostgreSQL's SQLSTATE, the prefix of a Valkey error reply and
 * ClickHouse's error code; and the messages of the errors that carry no code.
 * A failure it cannot place is Unknown, which DatastoreWait does not wait on
 * for ever: a migration that fails, or a bug, is no datastore that is away.
 */

export enum Datastore {
  Postgres = "postgres",
  Valkey = "valkey",
  ClickHouse = "clickhouse",
}

export enum DatastoreFailureKind {
  Refused = "refused",
  Unreachable = "unreachable",
  HostNotFound = "host-not-found",
  Tls = "tls",
  Authentication = "authentication",
  DatabaseMissing = "database-missing",
  TooManyConnections = "too-many-connections",
  Starting = "starting",
  // It cannot write to its disk: PostgreSQL's 53100, Valkey's MISCONF (#12767).
  DiskFull = "disk-full",
  Unknown = "unknown",
}

export interface DatastoreFailure {
  kind: DatastoreFailureKind;
  // What went wrong, in a few words: "authentication failed".
  reason: string;
  // The code it came with, when there is one: WRONGPASS, 28P01, ECONNREFUSED.
  code: string | null;
}

// Where a datastore is reached, for the settings a hint names.
export interface DatastoreHintOptions {
  // The ClickHouse read replica (CLICKHOUSE_READ_HOST), not the primary.
  isReadReplica?: boolean | undefined;
  // Valkey reached through Sentinel (VALKEY_SENTINELS).
  isSentinel?: boolean | undefined;
}

export const DATASTORE_NAMES: Record<Datastore, string> = {
  [Datastore.Postgres]: "PostgreSQL",
  [Datastore.Valkey]: "Valkey",
  [Datastore.ClickHouse]: "ClickHouse",
};

const REASONS: Record<DatastoreFailureKind, string> = {
  [DatastoreFailureKind.Refused]: "connection refused",
  [DatastoreFailureKind.Unreachable]: "no connection",
  [DatastoreFailureKind.HostNotFound]: "host name not found",
  [DatastoreFailureKind.Tls]: "TLS failed",
  [DatastoreFailureKind.Authentication]: "authentication failed",
  [DatastoreFailureKind.DatabaseMissing]: "database does not exist",
  [DatastoreFailureKind.TooManyConnections]: "too many connections",
  [DatastoreFailureKind.Starting]: "still starting",
  [DatastoreFailureKind.DiskFull]: "disk full",
  [DatastoreFailureKind.Unknown]: "unexpected error",
};

// Socket errors, by their errno code.
const SOCKET_CODES: Record<
  string,
  { kind: DatastoreFailureKind; reason: string }
> = {
  ECONNREFUSED: {
    kind: DatastoreFailureKind.Refused,
    reason: REASONS[DatastoreFailureKind.Refused],
  },
  ENOTFOUND: {
    kind: DatastoreFailureKind.HostNotFound,
    reason: REASONS[DatastoreFailureKind.HostNotFound],
  },
  EAI_AGAIN: {
    kind: DatastoreFailureKind.HostNotFound,
    reason: "host name lookup failed",
  },
  EAI_NONAME: {
    kind: DatastoreFailureKind.HostNotFound,
    reason: REASONS[DatastoreFailureKind.HostNotFound],
  },
  ETIMEDOUT: {
    kind: DatastoreFailureKind.Unreachable,
    reason: "connection timed out",
  },
  ESOCKETTIMEDOUT: {
    kind: DatastoreFailureKind.Unreachable,
    reason: "connection timed out",
  },
  EHOSTUNREACH: {
    kind: DatastoreFailureKind.Unreachable,
    reason: "host unreachable",
  },
  EHOSTDOWN: {
    kind: DatastoreFailureKind.Unreachable,
    reason: "host unreachable",
  },
  ENETUNREACH: {
    kind: DatastoreFailureKind.Unreachable,
    reason: "network unreachable",
  },
  ECONNRESET: {
    kind: DatastoreFailureKind.Unreachable,
    reason: "connection closed",
  },
  EPIPE: {
    kind: DatastoreFailureKind.Unreachable,
    reason: "connection closed",
  },
  ECONNABORTED: {
    kind: DatastoreFailureKind.Unreachable,
    reason: "connection closed",
  },
};

// Certificate and handshake errors, by the code Node gives them.
const TLS_CODES: Array<string> = [
  "DEPTH_ZERO_SELF_SIGNED_CERT",
  "SELF_SIGNED_CERT_IN_CHAIN",
  "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
  "UNABLE_TO_GET_ISSUER_CERT",
  "UNABLE_TO_GET_ISSUER_CERT_LOCALLY",
  "CERT_HAS_EXPIRED",
  "CERT_NOT_YET_VALID",
  "CERT_REVOKED",
  "ERR_TLS_CERT_ALTNAME_INVALID",
  "ERR_SSL_WRONG_VERSION_NUMBER",
  "ERR_SSL_PACKET_LENGTH_TOO_LONG",
  "EPROTO",
];

// PostgreSQL's SQLSTATE codes (and PgBouncer's, which uses the same).
const POSTGRES_SQLSTATES: Record<
  string,
  { kind: DatastoreFailureKind; reason?: string }
> = {
  "28P01": { kind: DatastoreFailureKind.Authentication },
  "28000": { kind: DatastoreFailureKind.Authentication },
  "3D000": { kind: DatastoreFailureKind.DatabaseMissing },
  "53300": { kind: DatastoreFailureKind.TooManyConnections },
  "53100": { kind: DatastoreFailureKind.DiskFull },
  "57P03": { kind: DatastoreFailureKind.Starting },
  "57P01": {
    kind: DatastoreFailureKind.Unreachable,
    reason: "PostgreSQL is shutting down",
  },
  "57P02": {
    kind: DatastoreFailureKind.Unreachable,
    reason: "PostgreSQL is shutting down",
  },
};

// Class 08, connection exception: PgBouncer answers most of its errors with it.
const POSTGRES_CONNECTION_EXCEPTION: RegExp = /^08[0-9A-Z]{3}$/;

// 28000 that is pg_hba.conf turning this client away, not a wrong role.
const PG_HBA_REFUSAL: RegExp = /no pg_hba\.conf entry/i;

// ClickHouse's error codes are numbers.
const DIGITS: RegExp = /^\d+$/;

// "(AUTHENTICATION_FAILED)": the name of a ClickHouse error, in its message.
const CLICKHOUSE_ERROR_NAME: RegExp = /\([A-Z][A-Z0-9]*_[A-Z0-9_]+\)/g;

// ClickHouse's error codes (their names are in its error messages).
const CLICKHOUSE_CODES: Record<
  string,
  { kind: DatastoreFailureKind; reason?: string }
> = {
  "516": { kind: DatastoreFailureKind.Authentication }, // AUTHENTICATION_FAILED
  "192": { kind: DatastoreFailureKind.Authentication }, // UNKNOWN_USER
  "193": { kind: DatastoreFailureKind.Authentication }, // WRONG_PASSWORD
  "194": { kind: DatastoreFailureKind.Authentication }, // REQUIRED_PASSWORD
  "195": {
    kind: DatastoreFailureKind.Authentication,
    reason: "this address is not allowed",
  }, // IP_ADDRESS_NOT_ALLOWED
  "81": { kind: DatastoreFailureKind.DatabaseMissing }, // UNKNOWN_DATABASE
  "202": { kind: DatastoreFailureKind.TooManyConnections }, // TOO_MANY_SIMULTANEOUS_QUERIES
  "203": { kind: DatastoreFailureKind.TooManyConnections }, // NO_FREE_CONNECTION
  "225": {
    kind: DatastoreFailureKind.Starting,
    reason: "its Keeper is not ready",
  }, // NO_ZOOKEEPER
  "999": {
    kind: DatastoreFailureKind.Starting,
    reason: "its Keeper is not ready",
  }, // KEEPER_EXCEPTION
  "242": { kind: DatastoreFailureKind.Starting }, // TABLE_IS_READ_ONLY
  "243": { kind: DatastoreFailureKind.DiskFull }, // NOT_ENOUGH_SPACE
  "159": {
    kind: DatastoreFailureKind.Unreachable,
    reason: "no answer in time",
  }, // TIMEOUT_EXCEEDED
  "209": {
    kind: DatastoreFailureKind.Unreachable,
    reason: "no answer in time",
  }, // SOCKET_TIMEOUT
  "210": {
    kind: DatastoreFailureKind.Unreachable,
    reason: "network error",
  }, // NETWORK_ERROR
  "279": {
    kind: DatastoreFailureKind.Unreachable,
    reason: "no replica answers",
  }, // ALL_CONNECTION_TRIES_FAILED
};

// Messages that say what happened, for errors that carry no code.
const MESSAGE_PATTERNS: Array<{
  pattern: RegExp;
  kind: DatastoreFailureKind;
  reason?: string;
  code?: string;
}> = [
  {
    pattern: /^WRONGPASS\b/,
    kind: DatastoreFailureKind.Authentication,
    code: "WRONGPASS",
  },
  {
    pattern: /^NOAUTH\b/,
    kind: DatastoreFailureKind.Authentication,
    code: "NOAUTH",
  },
  {
    pattern: /invalid password|invalid username-password pair/i,
    kind: DatastoreFailureKind.Authentication,
  },
  {
    pattern: /authentication failed/i,
    kind: DatastoreFailureKind.Authentication,
  },
  {
    pattern: /no pg_hba\.conf entry/i,
    kind: DatastoreFailureKind.Authentication,
    reason: "not allowed by pg_hba.conf",
  },
  {
    pattern: /^LOADING\b/,
    kind: DatastoreFailureKind.Starting,
    code: "LOADING",
  },
  {
    // Valkey could not save its data to disk, and refuses writes and PING.
    pattern: /^MISCONF\b/,
    kind: DatastoreFailureKind.DiskFull,
    reason: "it cannot save to disk",
    code: "MISCONF",
  },
  {
    pattern: /no space left on device|could not extend file/i,
    kind: DatastoreFailureKind.DiskFull,
  },
  {
    pattern: /^MASTERDOWN\b/,
    kind: DatastoreFailureKind.Starting,
    code: "MASTERDOWN",
  },
  {
    pattern:
      /the database system is (starting up|not yet accepting connections|in recovery mode)/i,
    kind: DatastoreFailureKind.Starting,
  },
  {
    pattern:
      /max number of clients reached|too many (clients|connections)|no more connections allowed|remaining connection slots are reserved/i,
    kind: DatastoreFailureKind.TooManyConnections,
  },
  {
    pattern: /database "[^"]*" does not exist|DB index is out of range/i,
    kind: DatastoreFailureKind.DatabaseMissing,
  },
  {
    pattern: /all sentinels are unreachable/i,
    kind: DatastoreFailureKind.Unreachable,
    reason: "no Sentinel answers",
  },
  {
    pattern:
      /certificate|does not support SSL|SSL is not enabled|wrong version number|secure TLS connection|TLS handshake|ssl3_get_record|tlsv1 alert/i,
    kind: DatastoreFailureKind.Tls,
  },
  {
    pattern:
      /server login has been failing|pgbouncer cannot connect to server|server conn crashed/i,
    kind: DatastoreFailureKind.Unreachable,
    reason: "PgBouncer cannot reach PostgreSQL",
  },
  {
    pattern:
      /connection terminated|connection ended unexpectedly|server closed the connection unexpectedly|connection is closed|socket hang up|socket closed/i,
    kind: DatastoreFailureKind.Unreachable,
    reason: "connection closed",
  },
  {
    pattern:
      /timeout expired|timeout exceeded when trying to connect|connection timeout|^timeout error\.?$|timed out/i,
    kind: DatastoreFailureKind.Unreachable,
    reason: "no answer in time",
  },
  {
    pattern: /\beconnrefused\b/i,
    kind: DatastoreFailureKind.Refused,
    code: "ECONNREFUSED",
  },
  {
    pattern: /\benotfound\b/i,
    kind: DatastoreFailureKind.HostNotFound,
    code: "ENOTFOUND",
  },
];

interface ErrorLike {
  code?: unknown;
  type?: unknown;
  message?: unknown;
  cause?: unknown;
  driverError?: unknown;
  originalError?: unknown;
  error?: unknown;
  errors?: unknown;
}

const MAX_ERRORS_READ: number = 12;
const MAX_UNKNOWN_MESSAGE_LENGTH: number = 200;

export default class DatastoreFailures {
  public static getName(datastore: Datastore): string {
    return DATASTORE_NAMES[datastore];
  }

  /*
   * What a failed attempt to connect to `datastore` was, from the error it
   * threw and the errors inside it: a wrapping error's cause, TypeORM's
   * driverError, the errors of an AggregateError (a host name with an IPv4
   * and an IPv6 address fails with one for each).
   */
  public static classify(
    datastore: Datastore,
    error: unknown,
  ): DatastoreFailure {
    const errors: Array<ErrorLike> = this.unwrap(error);

    // Codes first: they say exactly what happened.
    for (const candidate of errors) {
      const found: DatastoreFailure | null = this.fromCode(
        datastore,
        candidate,
      );

      if (found) {
        return found;
      }
    }

    // Then messages, for the errors that carry no code.
    for (const candidate of errors) {
      const message: string = this.messageOf(candidate);

      if (!message) {
        continue;
      }

      const found: DatastoreFailure | null =
        (datastore === Datastore.ClickHouse
          ? this.fromClickhouseMessage(message)
          : null) || this.fromMessagePatterns(message);

      if (found) {
        return found;
      }
    }

    const message: string = this.oneLine(this.messageOf(errors[0] || {}));

    return {
      kind: DatastoreFailureKind.Unknown,
      reason: message
        ? `${REASONS[DatastoreFailureKind.Unknown]}: ${message}`
        : REASONS[DatastoreFailureKind.Unknown],
      code: null,
    };
  }

  /*
   * Whether waiting can help: the datastore is away, still starting, full,
   * or turns this process away. Each of those ends without a restart of this
   * process once someone (or time) fixes it. An Unknown failure is none of
   * them.
   */
  public static isWorthWaitingFor(failure: DatastoreFailure): boolean {
    return failure.kind !== DatastoreFailureKind.Unknown;
  }

  /*
   * Whether this failure is expected while a datastore container is still
   * starting up or being recreated (connection refused, unreachable/timeout,
   * host not found yet, still starting, too many connections) rather than a
   * configuration or disk problem (wrong credentials, missing database, TLS,
   * disk full, unknown).
   */
  public static isTransientStartupFailure(failure: DatastoreFailure): boolean {
    return (
      failure.kind === DatastoreFailureKind.Starting ||
      failure.kind === DatastoreFailureKind.Refused ||
      failure.kind === DatastoreFailureKind.Unreachable ||
      failure.kind === DatastoreFailureKind.HostNotFound ||
      failure.kind === DatastoreFailureKind.TooManyConnections
    );
  }

  // "authentication failed (WRONGPASS)": the reason and its code.
  public static describe(failure: DatastoreFailure): string {
    return failure.code
      ? `${failure.reason} (${failure.code})`
      : failure.reason;
  }

  /*
   * The setting to check, as a sentence, or "" when there is none to check
   * (still starting, or a failure this cannot place). config.env's names
   * for Docker Compose, with the Helm chart's values in brackets.
   */
  public static getHint(
    datastore: Datastore,
    kind: DatastoreFailureKind,
    options: DatastoreHintOptions = {},
  ): string {
    switch (datastore) {
      case Datastore.Postgres:
        return this.getPostgresHint(kind);
      case Datastore.Valkey:
        return this.getValkeyHint(kind, Boolean(options.isSentinel));
      case Datastore.ClickHouse:
        return this.getClickhouseHint(kind, Boolean(options.isReadReplica));
      default:
        return "";
    }
  }

  private static getPostgresHint(kind: DatastoreFailureKind): string {
    switch (kind) {
      case DatastoreFailureKind.Refused:
      case DatastoreFailureKind.Unreachable:
        return "Check that PostgreSQL is running, and DATABASE_HOST and DATABASE_PORT in config.env (Helm: externalPostgres.host and externalPostgres.port).";
      case DatastoreFailureKind.HostNotFound:
        return "Check DATABASE_HOST in config.env (Helm: externalPostgres.host).";
      case DatastoreFailureKind.Tls:
        return "Check DATABASE_SSL_ENABLED, DATABASE_SSL_CA, DATABASE_SSL_CERT, DATABASE_SSL_KEY and DATABASE_SSL_REJECT_UNAUTHORIZED in config.env (Helm: externalPostgres.ssl).";
      case DatastoreFailureKind.Authentication:
        return "Check DATABASE_USERNAME and DATABASE_PASSWORD in config.env (Helm: postgresql.auth.postgresPassword, or externalPostgres.username and externalPostgres.password or its existingSecret).";
      case DatastoreFailureKind.DatabaseMissing:
        return "Check DATABASE_NAME in config.env (Helm: externalPostgres.database), or create the database.";
      case DatastoreFailureKind.TooManyConnections:
        return "Check PostgreSQL's max_connections against DATABASE_MAX_OPEN_CONNECTIONS: raise the first, or lower the second.";
      case DatastoreFailureKind.DiskFull:
        return "Check the free space on PostgreSQL's disk, and grow its volume if it is full (Helm: postgresql.primary.persistence.size).";
      default:
        return "";
    }
  }

  private static getValkeyHint(
    kind: DatastoreFailureKind,
    isSentinel: boolean,
  ): string {
    switch (kind) {
      case DatastoreFailureKind.Refused:
      case DatastoreFailureKind.Unreachable:
        return isSentinel
          ? "Check that Valkey and its Sentinels are running, and VALKEY_SENTINELS and VALKEY_SENTINEL_NAME in config.env (Helm: externalValkey.sentinel)."
          : "Check that Valkey is running, and VALKEY_HOST and VALKEY_PORT in config.env (Helm: externalValkey.host and externalValkey.port).";
      case DatastoreFailureKind.HostNotFound:
        return isSentinel
          ? "Check VALKEY_SENTINELS in config.env (Helm: externalValkey.sentinel.nodes)."
          : "Check VALKEY_HOST in config.env (Helm: externalValkey.host).";
      case DatastoreFailureKind.Tls:
        return "Check VALKEY_TLS_ENABLED, VALKEY_TLS_CA, VALKEY_TLS_CERT and VALKEY_TLS_KEY in config.env (Helm: externalValkey.tls).";
      case DatastoreFailureKind.Authentication:
        return "Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret).";
      case DatastoreFailureKind.DatabaseMissing:
        return "Check VALKEY_DB in config.env (Helm: externalValkey.database).";
      case DatastoreFailureKind.TooManyConnections:
        return "Check Valkey's maxclients, and raise it.";
      case DatastoreFailureKind.DiskFull:
        return "Check the free space on Valkey's disk, and that Valkey may write its snapshot there (Helm: valkey.master.persistence.size).";
      default:
        return "";
    }
  }

  private static getClickhouseHint(
    kind: DatastoreFailureKind,
    isReadReplica: boolean,
  ): string {
    if (isReadReplica) {
      switch (kind) {
        case DatastoreFailureKind.Refused:
        case DatastoreFailureKind.Unreachable:
          return "Check that the ClickHouse read replica is running, and CLICKHOUSE_READ_HOST and CLICKHOUSE_READ_PORT (Helm: externalClickhouse.readReplica.host and externalClickhouse.readReplica.port).";
        case DatastoreFailureKind.HostNotFound:
          return "Check CLICKHOUSE_READ_HOST (Helm: externalClickhouse.readReplica.host).";
        case DatastoreFailureKind.Authentication:
          return "Check CLICKHOUSE_READ_USER and CLICKHOUSE_READ_PASSWORD (Helm: externalClickhouse.readReplica.username and externalClickhouse.readReplica.password or its existingSecret).";
        default:
          break;
      }
    }

    switch (kind) {
      case DatastoreFailureKind.Refused:
      case DatastoreFailureKind.Unreachable:
        return "Check that ClickHouse is running, and CLICKHOUSE_HOST and CLICKHOUSE_PORT in config.env (Helm: externalClickhouse.host and externalClickhouse.port).";
      case DatastoreFailureKind.HostNotFound:
        return "Check CLICKHOUSE_HOST in config.env (Helm: externalClickhouse.host).";
      case DatastoreFailureKind.Tls:
        return "Check CLICKHOUSE_IS_HOST_HTTPS, CLICKHOUSE_TLS_ENABLED, CLICKHOUSE_TLS_CA, CLICKHOUSE_TLS_CERT and CLICKHOUSE_TLS_KEY in config.env (Helm: externalClickhouse.isHostHttps and externalClickhouse.tls).";
      case DatastoreFailureKind.Authentication:
        return "Check CLICKHOUSE_USER and CLICKHOUSE_PASSWORD in config.env (Helm: clickhouse.auth.password, or externalClickhouse.username and externalClickhouse.password or its existingSecret).";
      case DatastoreFailureKind.DatabaseMissing:
        return "Check CLICKHOUSE_DATABASE in config.env (Helm: externalClickhouse.database).";
      case DatastoreFailureKind.TooManyConnections:
        return "Check ClickHouse's max_concurrent_queries (CLICKHOUSE_MAX_CONCURRENT_QUERIES), and raise it.";
      case DatastoreFailureKind.DiskFull:
        return "Check the free space on ClickHouse's disk, and grow its volume if it is full (Helm: clickhouse.persistence.size).";
      default:
        return "";
    }
  }

  private static fromCode(
    datastore: Datastore,
    candidate: ErrorLike,
  ): DatastoreFailure | null {
    const code: string =
      typeof candidate.code === "string" ? candidate.code.trim() : "";

    if (!code) {
      return null;
    }

    if (datastore === Datastore.Postgres) {
      const sqlState:
        | { kind: DatastoreFailureKind; reason?: string }
        | undefined = POSTGRES_SQLSTATES[code];

      if (sqlState) {
        const message: string = this.messageOf(candidate);

        // 28000 is also pg_hba.conf turning this client away.
        if (code === "28000" && PG_HBA_REFUSAL.test(message)) {
          return {
            kind: DatastoreFailureKind.Authentication,
            reason: "not allowed by pg_hba.conf",
            code: code,
          };
        }

        return {
          kind: sqlState.kind,
          reason: sqlState.reason || REASONS[sqlState.kind],
          code: code,
        };
      }

      if (POSTGRES_CONNECTION_EXCEPTION.test(code)) {
        // PgBouncer's errors: its message says more than the class does.
        const fromMessage: DatastoreFailure | null = this.fromMessagePatterns(
          this.messageOf(candidate),
        );

        return fromMessage
          ? { ...fromMessage, code: fromMessage.code || code }
          : {
              kind: DatastoreFailureKind.Unreachable,
              reason: "connection failed",
              code: code,
            };
      }
    }

    if (datastore === Datastore.ClickHouse && DIGITS.test(code)) {
      const clickhouse:
        | { kind: DatastoreFailureKind; reason?: string }
        | undefined = CLICKHOUSE_CODES[code];

      if (clickhouse) {
        return {
          kind: clickhouse.kind,
          reason: clickhouse.reason || REASONS[clickhouse.kind],
          code:
            typeof candidate.type === "string" && candidate.type
              ? candidate.type
              : `Code ${code}`,
        };
      }
    }

    const socket: { kind: DatastoreFailureKind; reason: string } | undefined =
      SOCKET_CODES[code];

    if (socket) {
      return { kind: socket.kind, reason: socket.reason, code: code };
    }

    if (TLS_CODES.includes(code)) {
      return {
        kind: DatastoreFailureKind.Tls,
        reason: REASONS[DatastoreFailureKind.Tls],
        code: code,
      };
    }

    return null;
  }

  private static fromMessagePatterns(message: string): DatastoreFailure | null {
    if (!message) {
      return null;
    }

    for (const entry of MESSAGE_PATTERNS) {
      if (entry.pattern.test(message)) {
        return {
          kind: entry.kind,
          reason: entry.reason || REASONS[entry.kind],
          code: entry.code || null,
        };
      }
    }

    return null;
  }

  // "Code: 516. DB::Exception: ... (AUTHENTICATION_FAILED)", as text.
  private static fromClickhouseMessage(
    message: string,
  ): DatastoreFailure | null {
    const codeMatch: RegExpMatchArray | null = message.match(/Code: (\d+)\./);

    if (!codeMatch) {
      return null;
    }

    const code: string = codeMatch[1]!;
    const clickhouse:
      | { kind: DatastoreFailureKind; reason?: string }
      | undefined = CLICKHOUSE_CODES[code];

    if (!clickhouse) {
      return null;
    }

    // Its name, in capitals in brackets: the last such, before "(version ...)".
    const names: Array<string> = (
      message.match(CLICKHOUSE_ERROR_NAME) || []
    ).map((bracketed: string) => {
      return bracketed.slice(1, -1);
    });

    return {
      kind: clickhouse.kind,
      reason: clickhouse.reason || REASONS[clickhouse.kind],
      code: names.length > 0 ? names[names.length - 1]! : `Code ${code}`,
    };
  }

  // The error and the errors inside it, breadth first, each once.
  private static unwrap(error: unknown): Array<ErrorLike> {
    const found: Array<ErrorLike> = [];
    const seen: Set<unknown> = new Set<unknown>();
    const queue: Array<unknown> = [error];

    while (queue.length > 0 && found.length < MAX_ERRORS_READ) {
      const next: unknown = queue.shift();

      if (!next || typeof next !== "object" || seen.has(next)) {
        continue;
      }

      seen.add(next);
      const candidate: ErrorLike = next as ErrorLike;
      found.push(candidate);

      for (const inner of [
        candidate.cause,
        candidate.driverError,
        candidate.originalError,
        candidate.error,
      ]) {
        if (inner && typeof inner === "object") {
          queue.push(inner);
        }
      }

      if (Array.isArray(candidate.errors)) {
        queue.push(...candidate.errors);
      }
    }

    if (found.length === 0 && error !== undefined && error !== null) {
      found.push({ message: String(error) });
    }

    return found;
  }

  private static messageOf(candidate: ErrorLike): string {
    return typeof candidate.message === "string" ? candidate.message : "";
  }

  /*
   * The first line of a message, short, and with no ". " in it: the log
   * line DatastoreWait writes ends its cause at the first ". ", which the
   * doctor and diagnose.sh read it by.
   */
  private static oneLine(message: string): string {
    const firstLine: string = (message.split("\n")[0] || "").trim();
    const withoutSentences: string = firstLine
      .replace(/\.\s+/g, "; ")
      .replace(/\.$/, "");

    return withoutSentences.length > MAX_UNKNOWN_MESSAGE_LENGTH
      ? `${withoutSentences.slice(0, MAX_UNKNOWN_MESSAGE_LENGTH)}\u2026`
      : withoutSentences;
  }
}
