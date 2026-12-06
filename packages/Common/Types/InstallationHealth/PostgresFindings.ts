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
 *     OneUptime's own advisory locks (#12780);
 *   - a transaction held open - by a session, a prepared transaction or a
 *     replication slot - and a table vacuum has not cleaned (#12771).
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
 * What holds back the rows vacuum may remove (#12771). OneUptime's own
 * sessions cannot hold a transaction open for long: its pool sets
 * statement_timeout and idle_in_transaction_session_timeout. Another
 * client of its database can - a psql left in BEGIN, a long pg_dump, a
 * reporting tool - and so can a prepared transaction nobody committed and a
 * replication slot whose standby or consumer fell behind. Vacuum cannot
 * remove a row any of them may still see: the busiest tables and their
 * indexes bloat, queries slow down, the pool fills, and much later
 * transaction ID age climbs toward wraparound, far too late to be the first
 * word of it.
 *
 * A Warn once a transaction has been open an hour, a Fix past 6 hours or
 * once vacuum is held back by more than 100 million transaction IDs.
 */
export const POSTGRES_LONG_TRANSACTION_WARN_SECONDS: number = 60 * 60;
export const POSTGRES_LONG_TRANSACTION_FIX_SECONDS: number = 6 * 60 * 60;
export const POSTGRES_HELD_BACK_XMIN_AGE_FIX: number = 100_000_000;

/*
 * A table vacuum has not cleaned (#12771): more than
 * POSTGRES_BLOAT_DEAD_ROWS dead rows, over POSTGRES_BLOAT_DEAD_SHARE of its
 * live rows, and not vacuumed for POSTGRES_BLOAT_NOT_VACUUMED_SECONDS.
 */
export const POSTGRES_BLOAT_DEAD_ROWS: number = 1_000_000;
export const POSTGRES_BLOAT_DEAD_SHARE: number = 0.2;
export const POSTGRES_BLOAT_NOT_VACUUMED_SECONDS: number = 24 * 60 * 60;

/*
 * The application names a backup or a restore connects with: pg_dump's,
 * pg_dumpall's and pg_restore's own, and the Enterprise Edition's backups'
 * (PGAPPNAME in ee's PostgresTools). Its transaction is open as long as it
 * runs, on purpose.
 */
export const POSTGRES_BACKUP_APPLICATIONS: ReadonlyArray<string> = [
  "pg_dump",
  "pg_dumpall",
  "pg_restore",
  "oneuptime-backup",
];

// A client session holding a transaction open (#12771).
export interface InstallationHealthPostgresTransactionHolder
  extends InstallationHealthPostgresSession {
  /*
   * How many transaction IDs it holds vacuum back by: the age of its
   * transaction ID or of its snapshot, whichever is older. Null when it
   * holds neither, as a transaction that has only read does between
   * statements.
   */
  xminAge: number | null;
}

/*
 * A prepared transaction (PREPARE TRANSACTION): open, with no session,
 * until someone commits or rolls it back by its gid.
 */
export interface InstallationHealthPostgresPreparedTransaction {
  gid: string;
  // How long ago it was prepared, in seconds.
  preparedSeconds: number | null;
  xminAge: number | null;
}

/*
 * A replication slot that holds vacuum back: its standby (with
 * hot_standby_feedback) or its logical consumer has not caught up.
 */
export interface InstallationHealthPostgresReplicationSlot {
  name: string;
  xminAge: number | null;
}

// What holds back vacuum in OneUptime's database, as the doctor read it (#12771).
export interface InstallationHealthPostgresVacuumHolders {
  // The client session whose transaction has been open longest.
  oldestTransaction: InstallationHealthPostgresTransactionHolder | null;
  // The client session that holds vacuum back by the most transaction IDs.
  oldestSnapshot: InstallationHealthPostgresTransactionHolder | null;
  // The prepared transaction open longest.
  oldestPrepared: InstallationHealthPostgresPreparedTransaction | null;
  // The replication slot that holds vacuum back most.
  oldestSlot: InstallationHealthPostgresReplicationSlot | null;
}

// The table with the most dead rows that vacuum has not cleaned (#12771).
export interface InstallationHealthPostgresBloatedTable {
  // As SQL names it: its schema and its name, quoted where they need it.
  table: string;
  deadRows: number;
  liveRows: number;
  /*
   * Since vacuum, by hand or autovacuum, last ran on it, in seconds; null
   * when PostgreSQL has no record of it.
   */
  vacuumedSecondsAgo: number | null;
}

// How far vacuum is held back (#12771): "123.4 million transaction IDs".
export const INSTALLATION_HEALTH_POSTGRES_TRANSACTION_IDS: Readonly<{
  one: string;
  other: string;
}> = {
  one: translationKey("{{count}} million transaction IDs"),
  other: translationKey("{{count}} million transaction IDs"),
};

// How many dead rows a table holds (#12771): "5.2 million dead rows".
export const INSTALLATION_HEALTH_POSTGRES_DEAD_ROWS: Readonly<{
  one: string;
  other: string;
}> = {
  one: translationKey("{{count}} million dead rows"),
  other: translationKey("{{count}} million dead rows"),
};

const END_THE_SESSION_FIX: string = translationKey(
  "End it with SELECT pg_terminate_backend({{pid}}), which rolls back its transaction. If a tool of yours left it open, such as psql or a reporting tool, have it commit or roll back its transactions.",
);

/*
 * The long transaction's finding by what holds it open (#12771). A backup
 * is said to be one, so it is not ended blindly, and a migration is never
 * to be ended: one ended halfway starts over on the next start.
 */
export const INSTALLATION_HEALTH_POSTGRES_LONG_TRANSACTION_WORDS: Readonly<{
  session: { words: string; fix: string };
  // The session's transaction start is hidden from OneUptime's role.
  snapshot: { words: string; fix: string };
  backup: { words: string; fix: string };
  migration: { words: string; fix: string };
  prepared: { words: string; fix: string };
  slot: { words: string; fix: string };
}> = {
  session: {
    words: translationKey(
      "A PostgreSQL transaction has been open for {{open}}, so vacuum cannot remove the rows it may still see: {{session}}.",
    ),
    fix: END_THE_SESSION_FIX,
  },
  snapshot: {
    words: translationKey(
      "A PostgreSQL session holds back vacuum by {{xids}}, so vacuum cannot remove the rows it may still see: {{session}}.",
    ),
    fix: END_THE_SESSION_FIX,
  },
  backup: {
    words: translationKey(
      "A PostgreSQL backup or restore has held its transaction open for {{open}}, so vacuum cannot remove the rows it may still see: {{session}}.",
    ),
    fix: translationKey(
      "It is a backup or a restore: let it finish if it is still running, since ending it with SELECT pg_terminate_backend({{pid}}) makes it fail. End it only if it is stuck.",
    ),
  },
  migration: {
    words: translationKey(
      "A OneUptime migration has held a PostgreSQL transaction open for {{open}}, so vacuum cannot remove the rows it may still see: {{session}}.",
    ),
    fix: translationKey(
      "Let the migration finish, and do not end its session: a migration ended halfway starts over on the next start.",
    ),
  },
  prepared: {
    words: translationKey(
      "A PostgreSQL prepared transaction, {{gid}}, has been open for {{open}}, so vacuum cannot remove the rows it may still see.",
    ),
    fix: translationKey(
      "Commit or roll it back as the application that prepared it would: COMMIT PREPARED {{gid}}, or ROLLBACK PREPARED {{gid}}.",
    ),
  },
  slot: {
    words: translationKey(
      "PostgreSQL replication slot {{slot}} holds back vacuum by {{xids}}, so vacuum cannot remove the rows changed since its standby or consumer last caught up.",
    ),
    fix: translationKey(
      "If that standby or consumer is gone, drop the slot with SELECT pg_drop_replication_slot('{{slot}}'). If it is still in use, find out why it has fallen behind.",
    ),
  },
};

/*
 * The bloated table's finding (#12771): its catalogue's words, or these
 * when PostgreSQL has no record of a vacuum; its catalogue's fix, or one
 * that names what holds vacuum back first, since VACUUM cannot remove a
 * row that is still held.
 */
export const INSTALLATION_HEALTH_POSTGRES_TABLE_BLOAT_WORDS: Readonly<{
  neverVacuumed: string;
  heldBy: { session: string; prepared: string; slot: string };
}> = {
  neverVacuumed: translationKey(
    "PostgreSQL table {{table}} holds {{rows}}, more than a fifth of its live rows, and PostgreSQL has no record of vacuuming it.",
  ),
  heldBy: {
    session: translationKey(
      "Vacuum cannot remove them while {{session}} holds its transaction open. Once it has ended, run VACUUM (VERBOSE, ANALYZE) {{table}} to remove them.",
    ),
    prepared: translationKey(
      "Vacuum cannot remove them while the prepared transaction {{gid}} is open. Once it is committed or rolled back, run VACUUM (VERBOSE, ANALYZE) {{table}} to remove them.",
    ),
    slot: translationKey(
      "Vacuum cannot remove them while replication slot {{slot}} holds them back. Once its standby or consumer has caught up, or the slot is dropped, run VACUUM (VERBOSE, ANALYZE) {{table}} to remove them.",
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
  INSTALLATION_HEALTH_POSTGRES_TRANSACTION_IDS.other,
  INSTALLATION_HEALTH_POSTGRES_DEAD_ROWS.other,
  ...new Set(
    Object.values(INSTALLATION_HEALTH_POSTGRES_LONG_TRANSACTION_WORDS).flatMap(
      (variant: { words: string; fix: string }): Array<string> => {
        return [variant.words, variant.fix];
      },
    ),
  ),
  INSTALLATION_HEALTH_POSTGRES_TABLE_BLOAT_WORDS.neverVacuumed,
  ...Object.values(INSTALLATION_HEALTH_POSTGRES_TABLE_BLOAT_WORDS.heldBy),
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

// A length of time, in seconds: a finite number, at least zero.
const readSeconds: (value: number | null | undefined) => number | null = (
  value: number | null | undefined,
): number | null => {
  return typeof value === "number" && Number.isFinite(value) && value >= 0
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

/*
 * A name a fix's command takes, such as a table's or a gid: whole and
 * untrimmed, since a shortened one would not run, with no control
 * characters.
 */
const readSqlName: (value: string | null | undefined) => string | null = (
  value: string | null | undefined,
): string | null => {
  if (typeof value !== "string" || !value) {
    return null;
  }

  // eslint-disable-next-line no-control-regex
  return value.replace(/[\u0000-\u001f\u007f]/g, " ");
};

// A string as SQL quotes it: 'it''s'.
const toSqlLiteral: (value: string) => string = (value: string): string => {
  return `'${value.replace(/'/g, "''")}'`;
};

// Millions, to a tenth: 123456789 is 123.5.
const toMillions: (value: number) => number = (value: number): number => {
  return Math.round(value / 100_000) / 10;
};

// A backup or a restore, by the application name it connected with.
const isBackupApplication: (application: string | null) => boolean = (
  application: string | null,
): boolean => {
  return (
    typeof application === "string" &&
    POSTGRES_BACKUP_APPLICATIONS.includes(application.trim().toLowerCase())
  );
};

/*
 * What holds vacuum back the most, judged (#12771): the session, prepared
 * transaction or replication slot, how long it has been open and by how
 * many transaction IDs it holds vacuum back.
 */
type PostgresVacuumHolder =
  | {
      kind: "session";
      session: InstallationHealthPostgresTransactionHolder;
      openSeconds: number | null;
      xminAge: number | null;
      isFix: boolean;
    }
  | {
      kind: "prepared";
      gid: string;
      openSeconds: number;
      xminAge: number | null;
      isFix: boolean;
    }
  | {
      kind: "slot";
      name: string;
      openSeconds: null;
      xminAge: number;
      isFix: boolean;
    };

/*
 * Whether something open this long, holding vacuum back by this many
 * transaction IDs, is worth a finding, and whether a Fix: null when it is
 * not worth one.
 */
const judgeHolding: (data: {
  openSeconds: number | null;
  xminAge: number | null;
}) => { isFix: boolean } | null = (data: {
  openSeconds: number | null;
  xminAge: number | null;
}): { isFix: boolean } | null => {
  const isFix: boolean =
    (data.openSeconds !== null &&
      data.openSeconds > POSTGRES_LONG_TRANSACTION_FIX_SECONDS) ||
    (data.xminAge !== null && data.xminAge > POSTGRES_HELD_BACK_XMIN_AGE_FIX);

  if (
    !isFix &&
    !(
      data.openSeconds !== null &&
      data.openSeconds > POSTGRES_LONG_TRANSACTION_WARN_SECONDS
    )
  ) {
    return null;
  }

  return { isFix: isFix };
};

/*
 * The one holder a finding names: a Fix before a Warn, then what holds
 * vacuum back by the most transaction IDs, then what has been open
 * longest. Null when nothing has been open long enough to say.
 */
const getVacuumHolder: (
  holders: InstallationHealthPostgresVacuumHolders | null | undefined,
) => PostgresVacuumHolder | null = (
  holders: InstallationHealthPostgresVacuumHolders | null | undefined,
): PostgresVacuumHolder | null => {
  if (!holders) {
    return null;
  }

  const candidates: Array<PostgresVacuumHolder> = [];
  const seenPids: Set<number> = new Set<number>();

  for (const session of [holders.oldestTransaction, holders.oldestSnapshot]) {
    if (!session || seenPids.has(session.pid)) {
      continue;
    }

    seenPids.add(session.pid);

    const openSeconds: number | null = readSeconds(session.transactionSeconds);
    const xminAge: number | null = readAge(session.xminAge);
    const judged: { isFix: boolean } | null = judgeHolding({
      openSeconds: openSeconds,
      xminAge: xminAge,
    });

    if (judged) {
      candidates.push({
        kind: "session",
        session: session,
        openSeconds: openSeconds,
        xminAge: xminAge,
        // A migration is let to finish: never a Fix.
        isFix: judged.isFix && !session.isMigration,
      });
    }
  }

  const prepared: InstallationHealthPostgresPreparedTransaction | null =
    holders.oldestPrepared || null;
  const gid: string | null = readSqlName(prepared?.gid);
  const preparedSeconds: number | null = readSeconds(prepared?.preparedSeconds);

  // PostgreSQL always says when a transaction was prepared.
  if (prepared && gid && preparedSeconds !== null) {
    const xminAge: number | null = readAge(prepared.xminAge);
    const judged: { isFix: boolean } | null = judgeHolding({
      openSeconds: preparedSeconds,
      xminAge: xminAge,
    });

    if (judged) {
      candidates.push({
        kind: "prepared",
        gid: gid,
        openSeconds: preparedSeconds,
        xminAge: xminAge,
        isFix: judged.isFix,
      });
    }
  }

  const slot: InstallationHealthPostgresReplicationSlot | null =
    holders.oldestSlot || null;
  const slotName: string | null = readSqlName(slot?.name);
  const slotXminAge: number | null = readAge(slot?.xminAge);

  // A slot has no transaction open, only how far it holds vacuum back.
  if (
    slotName &&
    slotXminAge !== null &&
    judgeHolding({ openSeconds: null, xminAge: slotXminAge })
  ) {
    candidates.push({
      kind: "slot",
      name: slotName,
      openSeconds: null,
      xminAge: slotXminAge,
      isFix: true,
    });
  }

  candidates.sort(
    (left: PostgresVacuumHolder, right: PostgresVacuumHolder): number => {
      return (
        Number(right.isFix) - Number(left.isFix) ||
        (right.xminAge ?? -1) - (left.xminAge ?? -1) ||
        (right.openSeconds ?? -1) - (left.openSeconds ?? -1)
      );
    },
  );

  return candidates[0] || null;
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

  /*
   * The long transaction's finding (#12771): what holds vacuum back most,
   * named with what ends it - a Warn once it has been open
   * POSTGRES_LONG_TRANSACTION_WARN_SECONDS, a Fix past
   * POSTGRES_LONG_TRANSACTION_FIX_SECONDS or
   * POSTGRES_HELD_BACK_XMIN_AGE_FIX transaction IDs. A migration's stays a
   * Warn, since the fix is to let it finish.
   */
  public static getLongTransaction(
    holders: InstallationHealthPostgresVacuumHolders | null | undefined,
  ): PostgresFindingVerdict | null {
    const holder: PostgresVacuumHolder | null = getVacuumHolder(holders);

    if (!holder) {
      return null;
    }

    const xids: Record<string, { count: number; one: string; other: string }> =
      {
        xids: {
          count: toMillions(holder.xminAge ?? 0),
          ...INSTALLATION_HEALTH_POSTGRES_TRANSACTION_IDS,
        },
      };

    if (holder.kind === "prepared") {
      return {
        isFix: holder.isFix,
        ...INSTALLATION_HEALTH_POSTGRES_LONG_TRANSACTION_WORDS.prepared,
        values: { gid: toSqlLiteral(holder.gid) },
        durations: { open: holder.openSeconds },
      };
    }

    if (holder.kind === "slot") {
      return {
        isFix: holder.isFix,
        ...INSTALLATION_HEALTH_POSTGRES_LONG_TRANSACTION_WORDS.slot,
        values: { slot: holder.name },
        counts: xids,
      };
    }

    const session: InstallationHealthPostgresTransactionHolder = holder.session;
    const values: Record<string, string> = {
      pid: String(session.pid),
      session: PostgresFindingsUtil.describeSession(session),
    };

    const variant: { words: string; fix: string } = session.isMigration
      ? INSTALLATION_HEALTH_POSTGRES_LONG_TRANSACTION_WORDS.migration
      : isBackupApplication(session.application)
        ? INSTALLATION_HEALTH_POSTGRES_LONG_TRANSACTION_WORDS.backup
        : INSTALLATION_HEALTH_POSTGRES_LONG_TRANSACTION_WORDS.session;

    /*
     * How long it has been open is hidden from OneUptime's role: said by
     * how far it holds vacuum back, with the fix for what it is.
     */
    if (holder.openSeconds === null) {
      return {
        isFix: holder.isFix,
        words:
          INSTALLATION_HEALTH_POSTGRES_LONG_TRANSACTION_WORDS.snapshot.words,
        fix: variant.fix,
        values: values,
        counts: xids,
      };
    }

    return {
      isFix: holder.isFix,
      words: variant.words,
      fix: variant.fix,
      values: values,
      durations: { open: holder.openSeconds },
    };
  }

  /*
   * The bloated table's finding (#12771), a Warn: more than
   * POSTGRES_BLOAT_DEAD_ROWS dead rows, over POSTGRES_BLOAT_DEAD_SHARE of
   * its live rows, and no vacuum for POSTGRES_BLOAT_NOT_VACUUMED_SECONDS.
   * Its fix names what holds vacuum back, when the long transaction's
   * finding names something.
   */
  public static getTableBloat(
    table: InstallationHealthPostgresBloatedTable | null | undefined,
    holders: InstallationHealthPostgresVacuumHolders | null | undefined,
  ): PostgresFindingVerdict | null {
    if (!table) {
      return null;
    }

    const name: string | null = readSqlName(table.table);
    const deadRows: number | null = readAge(table.deadRows);
    const liveRows: number = readAge(table.liveRows) ?? 0;
    const vacuumedSecondsAgo: number | null = readSeconds(
      table.vacuumedSecondsAgo,
    );

    if (
      !name ||
      deadRows === null ||
      deadRows <= POSTGRES_BLOAT_DEAD_ROWS ||
      deadRows <= liveRows * POSTGRES_BLOAT_DEAD_SHARE ||
      (vacuumedSecondsAgo !== null &&
        vacuumedSecondsAgo <= POSTGRES_BLOAT_NOT_VACUUMED_SECONDS)
    ) {
      return null;
    }

    const holder: PostgresVacuumHolder | null = getVacuumHolder(holders);
    const values: Record<string, string> = { table: name };
    let fix: string | undefined = undefined;

    if (holder?.kind === "session") {
      values["session"] = PostgresFindingsUtil.describeSession(holder.session);
      fix = INSTALLATION_HEALTH_POSTGRES_TABLE_BLOAT_WORDS.heldBy.session;
    } else if (holder?.kind === "prepared") {
      values["gid"] = toSqlLiteral(holder.gid);
      fix = INSTALLATION_HEALTH_POSTGRES_TABLE_BLOAT_WORDS.heldBy.prepared;
    } else if (holder?.kind === "slot") {
      values["slot"] = holder.name;
      fix = INSTALLATION_HEALTH_POSTGRES_TABLE_BLOAT_WORDS.heldBy.slot;
    }

    return {
      isFix: false,
      words:
        vacuumedSecondsAgo === null
          ? INSTALLATION_HEALTH_POSTGRES_TABLE_BLOAT_WORDS.neverVacuumed
          : undefined,
      fix: fix,
      values: values,
      counts: {
        rows: {
          count: toMillions(deadRows),
          ...INSTALLATION_HEALTH_POSTGRES_DEAD_ROWS,
        },
      },
      durations:
        vacuumedSecondsAgo === null ? undefined : { since: vacuumedSecondsAgo },
    };
  }
}
