/*
 * MIGRATIONS A NEWER ONEUPTIME APPLIED (#12775).
 *
 * The migrations status compares the migrations this build ships with the
 * ones the database recorded: those it ships and the database has not are
 * pending. This is the other way round: recorded, and not shipped here. The
 * database was then migrated by a newer OneUptime - after a rollback (the
 * upgrade guide documents them: APP_TAG set back and npm run update, helm
 * rollback, image.tag pinned back), an old APP_TAG left in config.env, a
 * GitOps tool syncing an older chart, or while an upgrade replaces this
 * server. Some of that is harmless, a nullable column the old code ignores;
 * some breaks it: a NOT NULL column without a default fails the old code's
 * inserts, a renamed column its queries, and data migrations have rewritten
 * rows. The Health page says so (InstallationHealth's DatabaseNewerThanApp),
 * and nothing stops: a documented rollback stays possible.
 *
 * Read from the rows the status reads anyway: no other query.
 *
 *   - Schema migrations decide. One the database recorded, this build does
 *     not define, and that is later than this build's newest: TypeORM orders
 *     them by the timestamp in their name, so a later one is a newer
 *     build's. A migration a later build dropped or renamed is older than
 *     the newest here, and never makes the server look behind.
 *   - Neither table says when another version ran: TypeORM's records no
 *     time, and DataMigrations also holds the done markers of jobs, written
 *     at any time. So each version records, the first time it runs the
 *     migrations, which version it is and the newest schema migration it
 *     ships: a row of DataMigrations named MigratedBy:<timestamp>:<version>,
 *     as those markers are (Workers' MigratedByRecord). The newest record of
 *     a version whose schema is ahead of this one's says which version, and
 *     since when. A version from before these records wrote none: the
 *     Health page then says how many, not which or when.
 */

// A row of the migrations table TypeORM keeps.
export interface AppliedSchemaMigrationRow {
  name: string;
  timestamp: string | number | null;
}

// An executed row of DataMigrations.
export interface ExecutedDataMigrationRow {
  name: string;
  executedAt: string | Date | null;
}

// A version that ran the migrations, and when it first did (ISO).
export interface MigratedBy {
  version: string;
  at: string;
}

// What the Health page says of them.
export interface MigrationsAhead {
  // How many schema migrations a newer build applied.
  count: number;
  // The newest version ahead of this one that recorded running here.
  migratedBy: MigratedBy | null;
}

// The status fields getPostgresMigrationStatus and getDataMigrationStatus answer in.
export const SCHEMA_MIGRATIONS_AHEAD_FIELD: string = "migrationsAhead";
export const DATA_MIGRATED_BY_FIELD: string = "migratedBy";

export const MIGRATED_BY_RECORD_PREFIX: string = "MigratedBy:";

// DataMigrations.name is a varchar(100).
const MAX_RECORD_NAME_LENGTH: number = 100;

const MIGRATED_BY_RECORD: RegExp = /^MigratedBy:(\d{10,}):(.+)$/;

const LINE_BREAK: RegExp = /[\r\n]/;

// A migration's timestamp: its row's, or the epoch its name ends with.
const timestampOf: (
  name: string,
  timestamp?: string | number | null,
) => number | null = (
  name: string,
  timestamp?: string | number | null,
): number | null => {
  const fromRow: number = Number(timestamp);

  if (timestamp !== null && timestamp !== undefined && timestamp !== "") {
    if (Number.isFinite(fromRow) && fromRow > 0) {
      return fromRow;
    }
  }

  const match: RegExpMatchArray | null = name.match(/(\d{10,})$/);
  const fromName: number = match ? Number(match[1]) : NaN;

  return Number.isFinite(fromName) && fromName > 0 ? fromName : null;
};

const timeOf: (value: string | Date | null | undefined) => number | null = (
  value: string | Date | null | undefined,
): number | null => {
  if (!value) {
    return null;
  }

  const time: number = new Date(value).getTime();

  return Number.isNaN(time) ? null : time;
};

// A version a record can name: known, and on one line.
export function isRecordedVersion(version: string | null | undefined): boolean {
  const trimmed: string = String(version || "").trim();

  return (
    trimmed.length > 0 &&
    trimmed.toLowerCase() !== "unknown" &&
    !LINE_BREAK.test(trimmed)
  );
}

// The newest schema migration this build ships, by the timestamp its name ends with.
export function newestSchemaMigrationTimestamp(
  definedNames: Array<string>,
): number | null {
  let newest: number | null = null;

  for (const name of definedNames) {
    const timestamp: number | null = timestampOf(name);

    if (timestamp !== null && (newest === null || timestamp > newest)) {
      newest = timestamp;
    }
  }

  return newest;
}

/*
 * The name of the record a version writes the first time it runs the
 * migrations. None for a build that does not know its version (APP_VERSION
 * unset: "unknown"), and none that DataMigrations could not hold.
 */
export function migratedByRecordName(data: {
  schemaTimestamp: number | null;
  version: string | null | undefined;
}): string | null {
  const version: string = String(data.version || "").trim();

  if (
    !isRecordedVersion(version) ||
    data.schemaTimestamp === null ||
    !Number.isSafeInteger(data.schemaTimestamp) ||
    data.schemaTimestamp <= 0
  ) {
    return null;
  }

  const name: string = `${MIGRATED_BY_RECORD_PREFIX}${data.schemaTimestamp}:${version}`;

  return name.length <= MAX_RECORD_NAME_LENGTH ? name : null;
}

/*
 * The schema migrations the database recorded that a newer build applied:
 * not defined here, and later than the newest defined here. Their names,
 * oldest first; none where this build's own names carry no time.
 */
export function readSchemaMigrationsAhead(data: {
  definedNames: Array<string>;
  rows: Array<AppliedSchemaMigrationRow>;
}): Array<string> {
  const defined: Set<string> = new Set(data.definedNames);
  const newestDefined: number | null = newestSchemaMigrationTimestamp(
    data.definedNames,
  );

  if (newestDefined === null) {
    return [];
  }

  const ahead: Array<{ name: string; timestamp: number }> = [];

  for (const row of data.rows) {
    const name: string = String(row.name || "");
    const timestamp: number | null = timestampOf(name, row.timestamp);

    if (
      name &&
      !defined.has(name) &&
      timestamp !== null &&
      timestamp > newestDefined
    ) {
      ahead.push({ name: name, timestamp: timestamp });
    }
  }

  return ahead
    .sort(
      (
        a: { name: string; timestamp: number },
        b: { name: string; timestamp: number },
      ): number => {
        return a.timestamp - b.timestamp;
      },
    )
    .map((migration: { name: string; timestamp: number }): string => {
      return migration.name;
    });
}

/*
 * The newest version ahead of this build that recorded running the
 * migrations here: of the MigratedBy records whose schema is later than
 * the newest this build ships, the latest. Null where there is none.
 */
export function readMigratedByAhead(data: {
  definedNames: Array<string>;
  rows: Array<ExecutedDataMigrationRow>;
}): MigratedBy | null {
  const newestDefined: number | null = newestSchemaMigrationTimestamp(
    data.definedNames,
  );

  if (newestDefined === null) {
    return null;
  }

  let latest: { version: string; time: number } | null = null;

  for (const row of data.rows) {
    const match: RegExpMatchArray | null = String(row.name || "").match(
      MIGRATED_BY_RECORD,
    );
    const time: number | null = timeOf(row.executedAt);

    if (
      !match ||
      time === null ||
      Number(match[1]) <= newestDefined ||
      !isRecordedVersion(match[2])
    ) {
      continue;
    }

    if (!latest || time > latest.time) {
      latest = { version: String(match[2]).trim(), time: time };
    }
  }

  return latest
    ? { version: latest.version, at: new Date(latest.time).toISOString() }
    : null;
}

/*
 * What the Health page reads, from the two statuses: null where no schema
 * migration is ahead, as on every install that runs the newest version it
 * was migrated with, and where PostgreSQL did not answer.
 */
export function getMigrationsAhead(data: {
  postgres: Record<string, unknown> | null | undefined;
  dataMigrations: Record<string, unknown> | null | undefined;
}): MigrationsAhead | null {
  if (!data.postgres || data.postgres["connected"] !== true) {
    return null;
  }

  const names: unknown = data.postgres[SCHEMA_MIGRATIONS_AHEAD_FIELD];
  const count: number = Array.isArray(names) ? names.length : 0;

  if (count === 0) {
    return null;
  }

  const recorded: unknown = data.dataMigrations?.[DATA_MIGRATED_BY_FIELD];
  const migratedBy: Record<string, unknown> | null =
    recorded && typeof recorded === "object"
      ? (recorded as Record<string, unknown>)
      : null;
  const version: unknown = migratedBy?.["version"];
  const at: unknown = migratedBy?.["at"];

  return {
    count: count,
    migratedBy:
      typeof version === "string" &&
      isRecordedVersion(version) &&
      typeof at === "string" &&
      timeOf(at) !== null
        ? { version: version.trim(), at: at }
        : null,
  };
}
