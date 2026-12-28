import { translationKey } from "../Translator";
import SupportedVersionsUtil, {
  Datastore,
  DatastoreSupport,
} from "../Datastore/SupportedVersions";

/*
 * THE DATASTORE VERSIONS, AS ONEUPTIME HEALTH SAYS THEM (#12893).
 *
 * Docker Compose and the chart run PostgreSQL 15, which stops getting
 * fixes on 11 November 2027, and a PostgreSQL, ClickHouse or Valkey of
 * your own can run any version. OneUptime Health compares the version each
 * one says it runs with the versions OneUptime runs on
 * (Datastore/SupportedVersions):
 *
 *   - fix, when it is older than the oldest OneUptime runs on, naming both;
 *   - warn, from END_OF_LIFE_WARNING_MONTHS before the day its project
 *     stops fixing it, and after: "PostgreSQL 15 reaches end of life on
 *     2027-11-11", with the version to move to;
 *   - info, when it is newer than the newest OneUptime is tested on: worth
 *     knowing, never a warning.
 *
 * A Redis in Valkey's place says no Valkey version, and is said nothing
 * of, as any cache that speaks its protocol works. Nor is a datastore that
 * does not answer, or does not say its version: its own finding covers it.
 *
 * Pure, with no Node or browser APIs.
 */

// What the datastores say they run, as OneUptime Health read them.
export interface InstallationHealthDatastoreVersions {
  // SHOW server_version: "15.10 (Debian 15.10-1.pgdg120+1)".
  postgres?: string | null | undefined;
  // SELECT version(): "26.7.38.18".
  clickhouse?: string | null | undefined;
  // INFO server's valkey_version: "9.1.0". None from a Redis.
  valkey?: string | null | undefined;
  // The day they were read, as an ISO date: end of life is counted from it.
  readOn: string;
}

export enum DatastoreVersionVerdict {
  Unsupported = "unsupported",
  EndOfLife = "end-of-life",
  Untested = "untested",
}

// One datastore's version, and what OneUptime Health says of it.
export interface DatastoreVersionReading {
  // As the words name it: "PostgreSQL", "ClickHouse", "Valkey".
  name: string;
  verdict: DatastoreVersionVerdict;
  // As it compares: "15", "26.7".
  version: string;
  minimum: string;
  newestTested: string;
  // What to move to.
  recommended: string;
  // For an end of life: the day, as an ISO date, and whether it has come.
  endOfLife: string | null;
  isPastEndOfLife: boolean;
}

export const DATASTORE_VERSION_TITLE: string =
  translationKey("Datastore version");

// What each finding says. {{datastore}} is a name: PostgreSQL, ClickHouse or Valkey.
export const DATASTORE_VERSION_WORDS: Readonly<{
  unsupported: { words: string; fix: string };
  endOfLife: {
    words: string;
    wordsAfter: string;
    fix: string;
    fixOnDockerCompose: string;
    fixOnKubernetes: string;
    fixOnDockerComposeQuickstart: string;
  };
  untested: { words: string; fix: string };
}> = {
  unsupported: {
    words: translationKey(
      "{{datastore}} {{version}} is older than {{minimum}}, the oldest version OneUptime runs on. {{recommended}} is the version to move to.",
    ),
    fix: translationKey(
      "Back up, then move {{datastore}} as the upgrade guide describes.",
    ),
  },
  endOfLife: {
    words: translationKey(
      "{{datastore}} {{version}} reaches end of life on {{date}}, after which it gets no fixes, security fixes included. {{recommended}} is the version to move to.",
    ),
    wordsAfter: translationKey(
      "{{datastore}} {{version}} reached end of life on {{date}}, and gets no fixes, security fixes included. {{recommended}} is the version to move to.",
    ),
    fix: translationKey(
      "Back up, then run npm run upgrade-postgres on Docker Compose, move the chart's PostgreSQL to CloudNativePG with postgresOperator.cnpg.migrateFrom: standalone on Kubernetes, or upgrade a database of your own as its provider describes.",
    ),
    fixOnDockerCompose: translationKey(
      "Back up, then run npm run upgrade-postgres, or upgrade a database of your own as its provider describes.",
    ),
    fixOnKubernetes: translationKey(
      "Move the chart's PostgreSQL to CloudNativePG with postgresOperator.cnpg.migrateFrom: standalone, or upgrade a database of your own as its provider describes.",
    ),
    /*
     * The standalone quickstart (compose.quickstart.yml, #13059) pins its
     * PostgreSQL and has no npm run upgrade-postgres: what holds there.
     */
    fixOnDockerComposeQuickstart: translationKey(
      "Back up, then upgrade a database of your own as its provider describes. The quickstart's own PostgreSQL is the version compose.quickstart.yml names: the quickstart has no command that moves its data to a newer version.",
    ),
  },
  untested: {
    words: translationKey(
      "{{datastore}} {{version}} is newer than {{tested}}, the newest version OneUptime is tested on.",
    ),
    fix: translationKey(
      "Nothing to do while OneUptime works as it should. If something fails, run {{datastore}} {{tested}}.",
    ),
  },
};

// The upgrade guide's versions OneUptime runs on, and how to move to another.
export const DATASTORE_VERSIONS_GUIDE: string =
  "/docs/installation/upgrading#supported-versions";

export default class DatastoreVersionHealthUtil {
  /*
   * Each datastore's version that is worth a word, in the order
   * PostgreSQL, ClickHouse, Valkey. Nothing for one that is fine, one that
   * said no version, or with nothing read.
   */
  public static getReadings(
    versions: InstallationHealthDatastoreVersions | null | undefined,
  ): Array<DatastoreVersionReading> {
    if (!versions) {
      return [];
    }

    const readings: Array<DatastoreVersionReading> = [];

    for (const [datastore, version] of [
      [Datastore.PostgreSQL, versions.postgres],
      [Datastore.ClickHouse, versions.clickhouse],
      [Datastore.Valkey, versions.valkey],
    ] as Array<[Datastore, string | null | undefined]>) {
      const reading: DatastoreVersionReading | null =
        DatastoreVersionHealthUtil.read(datastore, version, versions.readOn);

      if (reading) {
        readings.push(reading);
      }
    }

    return readings;
  }

  // One datastore's version against what OneUptime runs on; null when fine.
  public static read(
    datastore: Datastore,
    version: string | null | undefined,
    readOn: string,
  ): DatastoreVersionReading | null {
    const comparable: string | null = SupportedVersionsUtil.getComparable(
      datastore,
      version,
    );

    if (!comparable) {
      return null;
    }

    const support: DatastoreSupport =
      SupportedVersionsUtil.getSupport(datastore);
    const reading: Omit<DatastoreVersionReading, "verdict"> = {
      name: datastore,
      version: comparable,
      minimum: support.minimum,
      newestTested: support.newestTested,
      recommended: support.recommended,
      endOfLife: null,
      isPastEndOfLife: false,
    };

    if (SupportedVersionsUtil.compare(comparable, support.minimum) < 0) {
      return { ...reading, verdict: DatastoreVersionVerdict.Unsupported };
    }

    const endOfLife: string | null = SupportedVersionsUtil.getEndOfLife(
      datastore,
      comparable,
    );
    const day: string = String(readOn || "").substring(0, 10);

    if (
      endOfLife &&
      day &&
      day >= SupportedVersionsUtil.getEndOfLifeWarningDate(endOfLife)
    ) {
      return {
        ...reading,
        verdict: DatastoreVersionVerdict.EndOfLife,
        endOfLife: endOfLife,
        isPastEndOfLife: day >= endOfLife,
      };
    }

    if (SupportedVersionsUtil.compare(comparable, support.newestTested) > 0) {
      return { ...reading, verdict: DatastoreVersionVerdict.Untested };
    }

    return null;
  }

  // The values a finding's words and fix are filled with.
  public static getValues(
    reading: DatastoreVersionReading,
  ): Record<string, string> {
    return {
      datastore: reading.name,
      version: reading.version,
      minimum: reading.minimum,
      tested: reading.newestTested,
      recommended: reading.recommended,
      ...(reading.endOfLife ? { date: reading.endOfLife } : {}),
    };
  }
}
