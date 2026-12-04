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
 *     (#12770).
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
 * Every sentence above, which the Admin Dashboard's locales must hold as
 * they hold the catalogue's.
 */
export const INSTALLATION_HEALTH_POSTGRES_WORDS: ReadonlyArray<string> = [
  INSTALLATION_HEALTH_POSTGRES_MULTIXACT_WRAPAROUND_WORDS,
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
}
