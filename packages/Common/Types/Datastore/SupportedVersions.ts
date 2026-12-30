/*
 * THE DATASTORE VERSIONS ONEUPTIME RUNS ON (#12893).
 *
 * OneUptime runs a PostgreSQL, a ClickHouse and a Valkey of its own, or
 * connects to yours (externalPostgres, externalClickhouse, externalValkey
 * on Helm; DATABASE_HOST, CLICKHOUSE_HOST, VALKEY_HOST on Docker Compose).
 * For each, this says:
 *
 *   - the oldest version OneUptime runs on: below it is something to fix;
 *   - the newest version it is tested on: above it works as far as anyone
 *     knows, and is worth knowing;
 *   - the version to move to, which a new install runs;
 *   - when each version stops getting fixes from its own project, where
 *     the project publishes a date: from END_OF_LIFE_WARNING_MONTHS before
 *     it, a version is worth moving off.
 *
 * OneUptime Health compares the version each datastore says it runs with
 * this (InstallationHealth/DatastoreVersionHealth). A version is compared
 * by its first `precision` numbers: PostgreSQL by its major version (15,
 * 17), ClickHouse by its year and month (26.8), Valkey by its major and
 * minor (9.1). A Redis or another cache that speaks Valkey's protocol in
 * its place says no Valkey version, and is held to nothing here: any of
 * them works.
 *
 * The images OneUptime ships (docker-compose.base.yml, config.example.env,
 * the chart's values.yaml) and the upgrade guide's "Datastore versions" and
 * "Supported versions" (installation/upgrading) are held to this by
 * packages/App/Tests/FeatureSet/Docs/SupportedDatastoreVersions.test.ts.
 *
 * Pure, with no Node or browser APIs.
 */

export enum Datastore {
  PostgreSQL = "PostgreSQL",
  ClickHouse = "ClickHouse",
  Valkey = "Valkey",
}

export interface DatastoreEndOfLife {
  version: string;
  // The day its project stops fixing it, as an ISO date: "2027-11-11".
  date: string;
}

export interface DatastoreSupport {
  datastore: Datastore;
  // How many of a version's numbers compare: 1 for "15", 2 for "26.8".
  precision: number;
  minimum: string;
  newestTested: string;
  // What a new install runs, and what to move to.
  recommended: string;
  endOfLife: Array<DatastoreEndOfLife>;
}

/*
 * A version is worth moving off from this many months before its end of
 * life: time to plan a move such as `npm run upgrade-postgres`.
 */
export const END_OF_LIFE_WARNING_MONTHS: number = 6;

export const SUPPORTED_DATASTORE_VERSIONS: ReadonlyArray<DatastoreSupport> = [
  {
    datastore: Datastore.PostgreSQL,
    precision: 1,
    minimum: "15",
    newestTested: "17",
    recommended: "17",
    // https://www.postgresql.org/support/versioning/
    endOfLife: [
      { version: "13", date: "2025-11-13" },
      { version: "14", date: "2026-11-12" },
      { version: "15", date: "2027-11-11" },
      { version: "16", date: "2028-11-09" },
      { version: "17", date: "2029-11-08" },
      { version: "18", date: "2030-11-14" },
    ],
  },
  {
    datastore: Datastore.ClickHouse,
    precision: 2,
    minimum: "26.7",
    newestTested: "26.8",
    recommended: "26.8",
    /*
     * ClickHouse publishes no dates ahead: it fixes its three newest versions,
     * and one with long-term support, as 26.8 is, for a year. 26.7 left its
     * list (https://github.com/ClickHouse/ClickHouse/blob/master/SECURITY.md)
     * on this day, with the release of 26.10. 26.8 came out on 30 August 2026:
     * its day goes here together with the version to move to after it, as a
     * warning before that would have none to name.
     */
    endOfLife: [{ version: "26.7", date: "2026-10-24" }],
  },
  {
    datastore: Datastore.Valkey,
    precision: 2,
    // Valkey's first release, the Redis 7.2 it forked from.
    minimum: "7.2",
    newestTested: "9.1",
    recommended: "9.1",
    endOfLife: [],
  },
];

// The numbers of a version as written: "15.10 (Debian ...)" is [15, 10].
const LEADING_VERSION: RegExp = /^\s*v?(\d+(?:\.\d+)*)/;

export default class SupportedVersionsUtil {
  public static getSupport(datastore: Datastore): DatastoreSupport {
    return SUPPORTED_DATASTORE_VERSIONS.find(
      (support: DatastoreSupport): boolean => {
        return support.datastore === datastore;
      },
    ) as DatastoreSupport;
  }

  /*
   * The numbers a version starts with, or null when it starts with none:
   * "15.10 (Debian 15.10-1.pgdg120+1)", "26.8.80.15", "9.1.0".
   */
  public static parse(version: unknown): Array<number> | null {
    if (typeof version !== "string") {
      return null;
    }

    const match: RegExpMatchArray | null = version.match(LEADING_VERSION);

    if (!match) {
      return null;
    }

    return match[1]!.split(".").map((part: string): number => {
      return Number(part);
    });
  }

  /*
   * A version as it compares for `datastore`: its first `precision`
   * numbers, "15" or "26.8". Null when it is no version.
   */
  public static getComparable(
    datastore: Datastore,
    version: unknown,
  ): string | null {
    const numbers: Array<number> | null = SupportedVersionsUtil.parse(version);
    const precision: number =
      SupportedVersionsUtil.getSupport(datastore).precision;

    if (!numbers || numbers.length < precision) {
      return null;
    }

    return numbers.slice(0, precision).join(".");
  }

  // Below zero when `left` is older, zero when the same, above when newer.
  public static compare(left: string, right: string): number {
    const leftNumbers: Array<number> = SupportedVersionsUtil.parse(left) || [];
    const rightNumbers: Array<number> =
      SupportedVersionsUtil.parse(right) || [];
    const length: number = Math.max(leftNumbers.length, rightNumbers.length);

    for (let index: number = 0; index < length; index++) {
      const difference: number =
        (leftNumbers[index] || 0) - (rightNumbers[index] || 0);

      if (difference !== 0) {
        return difference;
      }
    }

    return 0;
  }

  // When `version` of `datastore` stops getting fixes, or null with no date.
  public static getEndOfLife(
    datastore: Datastore,
    version: string,
  ): string | null {
    const entry: DatastoreEndOfLife | undefined =
      SupportedVersionsUtil.getSupport(datastore).endOfLife.find(
        (candidate: DatastoreEndOfLife): boolean => {
          return (
            SupportedVersionsUtil.compare(candidate.version, version) === 0
          );
        },
      );

    return entry ? entry.date : null;
  }

  /*
   * From when a version with this end of life is worth moving off:
   * END_OF_LIFE_WARNING_MONTHS before it, as an ISO date. A day the month
   * has not ("08-31" back to February) is its last.
   */
  public static getEndOfLifeWarningDate(endOfLife: string): string {
    const [year, month, day] = endOfLife.split("-").map(Number) as [
      number,
      number,
      number,
    ];
    const monthsSinceYearZero: number =
      year * 12 + (month - 1) - END_OF_LIFE_WARNING_MONTHS;
    const warningYear: number = Math.floor(monthsSinceYearZero / 12);
    const warningMonth: number = (monthsSinceYearZero % 12) + 1;
    const daysInMonth: number = new Date(
      Date.UTC(warningYear, warningMonth, 0),
    ).getUTCDate();

    return [
      String(warningYear).padStart(4, "0"),
      String(warningMonth).padStart(2, "0"),
      String(Math.min(day, daysInMonth)).padStart(2, "0"),
    ].join("-");
  }
}
