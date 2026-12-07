import { translationKey } from "../Translator";

/*
 * A DATABASE A NEWER ONEUPTIME MIGRATED (#12775).
 *
 * The facts the server reads of it (Server/Utils/InstanceHealth/
 * MigrationsAhead): how many schema migrations the database recorded that
 * this build does not ship and that are later than its newest, and the
 * newest version ahead of this one that recorded running here, with since
 * when. InstallationHealth's DatabaseNewerThanApp says them: worth a look,
 * never more, since a documented rollback is one.
 */
export interface InstallationHealthMigrationsAhead {
  count: number;
  // Null where no version ahead of this one recorded it: one from before the records.
  migratedBy: {
    version: string;
    // ISO.
    at: string;
  } | null;
}

// How many migrations, in the reader's language.
export const INSTALLATION_HEALTH_MIGRATIONS: Readonly<{
  one: string;
  other: string;
}> = {
  one: translationKey("{{count}} migration"),
  other: translationKey("{{count}} migrations"),
};

// The words where a version ahead of this one recorded running here.
export const INSTALLATION_HEALTH_DATABASE_MIGRATED_BY_WORDS: string =
  translationKey(
    "The database was migrated by a newer version of OneUptime than this one: it has {{migrations}} this version does not know, and OneUptime {{version}} ran on it from {{time}}.",
  );
