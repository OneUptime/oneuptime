import { translationKey } from "../Translator";

/*
 * WHAT ONEUPTIME HEALTH SAYS OF POSTGRESQL, BEYOND WHETHER IT ANSWERS.
 *
 * The words of the PostgreSQL findings that are not their catalogue's
 * (InstallationHealth's INSTALLATION_HEALTH_WORDS), and the rules that
 * choose between them, which InstallationHealth's postgresHealthFindings
 * applies to what the doctor read (Server/Utils/InstanceHealth/
 * PostgresReadings):
 *
 *   - wraparound by multixact IDs, which halt writes as transaction IDs do
 *     (#12770);
 *   - lock waits that last, with the session they wait for, never
 *     OneUptime's own advisory locks (#12780).
 *
 * A finding names a PostgreSQL session by its process ID, application,
 * user, address and state - never its query, which may hold data - so the
 * Community Edition, whose PostgreSQL page is the Enterprise Edition's, has
 * what it needs to act in the finding itself.
 *
 * Pure, with no Node or browser APIs.
 */

/*
 * The wraparound finding, when multixact IDs are nearer their limit than
 * transaction IDs: the same limit, the same halt, and the same fix
 * (VACUUM FREEZE freezes both).
 */
export const INSTALLATION_HEALTH_POSTGRES_MULTIXACT_WRAPAROUND_WORDS: string =
  translationKey(
    "PostgreSQL multixact ID age is at {{percent}}% of the wraparound limit, where PostgreSQL halts all writes. Row locks that several transactions share, such as those of foreign keys, use multixact IDs.",
  );

/*
 * PostgreSQL's lock waits (#12780). Only a wait that has lasted counts: one
 * of a few milliseconds at the moment of the check is gone on reload, and
 * five of them made a Fix that came and went. A wait for an advisory lock
 * never counts: those are OneUptime's own, on purpose - ProjectLimitLock's
 * writes to one project one after another, and a replica waiting its turn
 * while another migrates.
 */
export const POSTGRES_LOCK_WAIT_COUNTED_AFTER_SECONDS: number = 30;
export const POSTGRES_LOCK_WAIT_WARN_AFTER_SECONDS: number = 5 * 60;
export const POSTGRES_LOCK_WAITS_FIX_COUNT: number = 5;

// A PostgreSQL session, as a finding names it.
export interface InstallationHealthPostgresSession {
  // Its process ID: 0 for a prepared transaction, which has no session.
  pid: number;
  user: string | null;
  application: string | null;
  clientAddress: string | null;
  // "active", "idle in transaction"... null when PostgreSQL hid it.
  state: string | null;
  // How long its transaction has been open, in seconds; null when none is.
  transactionSeconds: number | null;
  // It holds one of OneUptime's migration locks: it runs a migration.
  isMigration: boolean;
}

// The lock waits the doctor read (#12780).
export interface InstallationHealthPostgresLockWaits {
  /*
   * Queries waiting for a lock that is not advisory: for more than
   * POSTGRES_LOCK_WAIT_COUNTED_AFTER_SECONDS, and of those, for more than
   * POSTGRES_LOCK_WAIT_WARN_AFTER_SECONDS.
   */
  waitingLong: number;
  waitingVeryLong: number;
  // The longest of those waits, in seconds; null when none counts.
  longestWaitSeconds: number | null;
  /*
   * The session most of them wait for, at the head of their chain: the one
   * that does not wait itself. Null when PostgreSQL named none.
   */
  blocker: InstallationHealthPostgresSession | null;
  /*
   * Queries waiting for an advisory lock, and the session most of them wait
   * for: never a finding, since they wait on purpose. "3 processes wait for
   * the migration lock held by pid 4123", for a reader that tells more
   * than findings.
   */
  advisoryWaits: number;
  advisoryHolder: InstallationHealthPostgresSession | null;
}

/*
 * A PostgreSQL finding as PostgresFindingsUtil judges it. InstallationHealth
 * gives it its catalogue's title, its catalogue's words and fix where it
 * has none of its own, and says its counts and lengths of time in the
 * reader's plural.
 */
export interface PostgresFindingVerdict {
  isFix: boolean;
  words?: string | undefined;
  fix?: string | undefined;
  values: Record<string, string>;
  // Counts, by placeholder, with their two English sentences.
  counts?:
    | Record<string, { count: number; one: string; other: string }>
    | undefined;
  // Lengths of time, by placeholder, in seconds.
  durations?: Record<string, number> | undefined;
}

// How many queries wait for a lock (#12780).
export const INSTALLATION_HEALTH_POSTGRES_QUERIES: Readonly<{
  one: string;
  other: string;
}> = {
  one: translationKey("{{count}} query"),
  other: translationKey("{{count}} queries"),
};

/*
 * The lock waits' finding by what holds the lock (#12780); its catalogue's
 * words where PostgreSQL named nothing. Its fix never says to end a
 * session that runs a migration: a migration ended halfway starts over on
 * the next start, and holds its locks again.
 */
export const INSTALLATION_HEALTH_POSTGRES_LOCK_WAITS_WORDS: Readonly<{
  session: { words: string; fix: string };
  migration: { words: string; fix: string };
  prepared: { words: string; fix: string };
}> = {
  session: {
    words: translationKey(
      "PostgreSQL queries have waited more than 30 seconds for a lock: {{queries}}, the longest for {{waited}}. The session holding the lock is {{session}}.",
    ),
    fix: translationKey(
      "End that session with SELECT pg_terminate_backend({{pid}}), which rolls back its open transaction, unless it is running a migration: never end a session that runs a migration, let it finish.",
    ),
  },
  migration: {
    words: translationKey(
      "PostgreSQL queries have waited more than 30 seconds for a lock: {{queries}}, the longest for {{waited}}. The session holding the lock, {{session}}, is running a OneUptime migration.",
    ),
    fix: translationKey(
      "Let the migration finish, and do not end its session: the queries carry on once it is done.",
    ),
  },
  prepared: {
    words: translationKey(
      "PostgreSQL queries have waited more than 30 seconds for a lock: {{queries}}, the longest for {{waited}}. A prepared transaction holds the lock.",
    ),
    fix: translationKey(
      "Find it in pg_prepared_xacts, and commit or roll it back as the application that prepared it would, with COMMIT PREPARED or ROLLBACK PREPARED and its gid.",
    ),
  },
};

/*
 * Every sentence above, which the Admin Dashboard's locales must hold as
 * they hold the catalogue's.
 */
export const INSTALLATION_HEALTH_POSTGRES_WORDS: ReadonlyArray<string> = [
  INSTALLATION_HEALTH_POSTGRES_MULTIXACT_WRAPAROUND_WORDS,
  INSTALLATION_HEALTH_POSTGRES_QUERIES.other,
  ...Object.values(INSTALLATION_HEALTH_POSTGRES_LOCK_WAITS_WORDS).flatMap(
    (variant: { words: string; fix: string }): Array<string> => {
      return [variant.words, variant.fix];
    },
  ),
];

// How near wraparound PostgreSQL is, and by which of its two counters.
export interface PostgresWraparoundVerdict {
  percent: number;
  // Multixact IDs are nearer the limit than transaction IDs.
  isMultiXact: boolean;
}

// A count that can be judged: a finite number, at least zero.
const readAge: (value: number | null | undefined) => number | null = (
  value: number | null | undefined,
): number | null => {
  return typeof value === "number" && Number.isFinite(value) && value > 0
    ? value
    : null;
};

// A whole count, 0 when it is not one.
const readCount: (value: number | null | undefined) => number = (
  value: number | null | undefined,
): number => {
  return typeof value === "number" && Number.isFinite(value) && value > 0
    ? Math.floor(value)
    : 0;
};

/*
 * What a client named itself, as a finding may show it: any client sets its
 * application_name, so with no control characters, and cut short.
 */
const MAX_SESSION_NAME_LENGTH: number = 64;

const readName: (value: string | null | undefined) => string | null = (
  value: string | null | undefined,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  // eslint-disable-next-line no-control-regex
  const name: string = value.replace(/[\u0000-\u001f\u007f]/g, " ").trim();

  if (!name) {
    return null;
  }

  return name.length > MAX_SESSION_NAME_LENGTH
    ? `${name.slice(0, MAX_SESSION_NAME_LENGTH - 1)}…`
    : name;
};

export default class PostgresFindingsUtil {
  /*
   * The share of `limit` the older of the two ages is at, and whether it is
   * the multixact ID age; null when neither was read.
   */
  public static getWraparound(data: {
    transactionIdAge: number | null | undefined;
    multiXactIdAge: number | null | undefined;
    limit: number;
  }): PostgresWraparoundVerdict | null {
    const transactionIdAge: number | null = readAge(data.transactionIdAge);
    const multiXactIdAge: number | null = readAge(data.multiXactIdAge);

    if (
      (transactionIdAge === null && multiXactIdAge === null) ||
      !(data.limit > 0)
    ) {
      return null;
    }

    const isMultiXact: boolean =
      multiXactIdAge !== null && multiXactIdAge > (transactionIdAge ?? 0);

    return {
      percent:
        ((isMultiXact ? multiXactIdAge! : transactionIdAge!) / data.limit) *
        100,
      isMultiXact: isMultiXact,
    };
  }

  /*
   * The share of PostgreSQL's connections in use: of what OneUptime's role
   * can open (max_connections less the reserved slots, #12770), or of
   * max_connections from a reader that did not read the reserved slots.
   * Null when either side is missing.
   */
  public static getConnectionShare(data: {
    inUse: number | null | undefined;
    usable: number | null | undefined;
    max: number | null | undefined;
  }): { inUse: number; limit: number; percent: number } | null {
    const inUse: number | null =
      typeof data.inUse === "number" &&
      Number.isFinite(data.inUse) &&
      data.inUse >= 0
        ? data.inUse
        : null;
    const limit: number | null =
      typeof data.usable === "number" &&
      Number.isFinite(data.usable) &&
      data.usable > 0
        ? data.usable
        : typeof data.max === "number" &&
            Number.isFinite(data.max) &&
            data.max > 0
          ? data.max
          : null;

    if (inUse === null || limit === null) {
      return null;
    }

    return { inUse: inUse, limit: limit, percent: (inUse / limit) * 100 };
  }

  /*
   * A session as a finding names it, in PostgreSQL's own terms, which read
   * the same in every language: "pid 4123 (psql, oneuptime@10.0.0.5, idle
   * in transaction)", or its process ID alone when PostgreSQL hid the rest.
   */
  public static describeSession(
    session: InstallationHealthPostgresSession,
  ): string {
    const user: string | null = readName(session.user);
    const address: string | null = readName(session.clientAddress);
    const who: string | null =
      user && address ? `${user}@${address}` : user || address;
    const parts: Array<string> = [
      readName(session.application),
      who,
      readName(session.state),
    ].filter((part: string | null): part is string => {
      return Boolean(part);
    });

    return parts.length > 0
      ? `pid ${session.pid} (${parts.join(", ")})`
      : `pid ${session.pid}`;
  }

  /*
   * The lock waits' finding (#12780): a Fix once
   * POSTGRES_LOCK_WAITS_FIX_COUNT queries have waited more than
   * POSTGRES_LOCK_WAIT_COUNTED_AFTER_SECONDS, a Warn once one has waited
   * more than POSTGRES_LOCK_WAIT_WARN_AFTER_SECONDS, and none for shorter
   * waits or advisory ones. Behind a migration it stays a Warn: the fix is
   * to let it finish.
   */
  public static getLockWaits(
    lockWaits: InstallationHealthPostgresLockWaits | null | undefined,
  ): PostgresFindingVerdict | null {
    if (!lockWaits) {
      return null;
    }

    const waitingLong: number = readCount(lockWaits.waitingLong);
    const waitingVeryLong: number = Math.min(
      waitingLong,
      readCount(lockWaits.waitingVeryLong),
    );

    if (waitingLong < POSTGRES_LOCK_WAITS_FIX_COUNT && waitingVeryLong === 0) {
      return null;
    }

    const blocker: InstallationHealthPostgresSession | null =
      lockWaits.blocker || null;
    const variant: { words: string; fix: string } | null = !blocker
      ? null
      : blocker.pid === 0
        ? INSTALLATION_HEALTH_POSTGRES_LOCK_WAITS_WORDS.prepared
        : blocker.isMigration
          ? INSTALLATION_HEALTH_POSTGRES_LOCK_WAITS_WORDS.migration
          : INSTALLATION_HEALTH_POSTGRES_LOCK_WAITS_WORDS.session;

    return {
      isFix:
        waitingLong >= POSTGRES_LOCK_WAITS_FIX_COUNT &&
        !(blocker && blocker.pid > 0 && blocker.isMigration),
      words: variant?.words,
      fix: variant?.fix,
      values:
        blocker && blocker.pid > 0
          ? {
              pid: String(blocker.pid),
              session: PostgresFindingsUtil.describeSession(blocker),
            }
          : {},
      counts: {
        queries: {
          count: waitingLong,
          ...INSTALLATION_HEALTH_POSTGRES_QUERIES,
        },
      },
      durations: {
        waited:
          readAge(lockWaits.longestWaitSeconds) ??
          POSTGRES_LOCK_WAIT_COUNTED_AFTER_SECONDS,
      },
    };
  }
}
