import SupportedVersionsUtil, {
  Datastore,
  DatastoreEndOfLife,
  DatastoreSupport,
  END_OF_LIFE_WARNING_MONTHS,
  SUPPORTED_DATASTORE_VERSIONS,
} from "../../../Types/Datastore/SupportedVersions";
import { describe, expect, test } from "@jest/globals";

/*
 * THE DATASTORE VERSIONS ONEUPTIME RUNS ON (#12893).
 *
 * One entry a datastore: the oldest version, the newest tested, the one a
 * new install runs, and the days PostgreSQL's versions stop getting fixes.
 * A version as a datastore writes it is read by its first numbers:
 * PostgreSQL by its major version, ClickHouse by year and month, Valkey by
 * major and minor.
 */

describe("the catalogue", () => {
  test("has PostgreSQL, ClickHouse and Valkey, once each", () => {
    expect(
      SUPPORTED_DATASTORE_VERSIONS.map((support: DatastoreSupport): string => {
        return support.datastore;
      }),
    ).toEqual([Datastore.PostgreSQL, Datastore.ClickHouse, Datastore.Valkey]);
  });

  test.each([...SUPPORTED_DATASTORE_VERSIONS])(
    "$datastore: oldest <= recommended <= newest tested, each written to its precision",
    (support: DatastoreSupport) => {
      for (const version of [
        support.minimum,
        support.newestTested,
        support.recommended,
      ]) {
        expect(version.split(".")).toHaveLength(support.precision);
        expect(
          SupportedVersionsUtil.getComparable(support.datastore, version),
        ).toBe(version);
      }

      expect(
        SupportedVersionsUtil.compare(support.minimum, support.recommended),
      ).toBeLessThanOrEqual(0);
      expect(
        SupportedVersionsUtil.compare(
          support.recommended,
          support.newestTested,
        ),
      ).toBeLessThanOrEqual(0);
    },
  );

  test.each([...SUPPORTED_DATASTORE_VERSIONS])(
    "$datastore: its ends of life are ISO days, oldest version first, each later than the one before",
    (support: DatastoreSupport) => {
      support.endOfLife.forEach(
        (entry: DatastoreEndOfLife, index: number): void => {
          expect(entry.date).toMatch(/^\d{4}-\d{2}-\d{2}$/);
          expect(new Date(`${entry.date}T00:00:00Z`).toISOString()).toBe(
            `${entry.date}T00:00:00.000Z`,
          );

          if (index > 0) {
            const before: DatastoreEndOfLife = support.endOfLife[index - 1]!;

            expect(
              SupportedVersionsUtil.compare(before.version, entry.version),
            ).toBeLessThan(0);
            expect(before.date < entry.date).toBe(true);
          }
        },
      );
    },
  );

  test("PostgreSQL's ends of life are the PostgreSQL project's", () => {
    // https://www.postgresql.org/support/versioning/
    expect(
      SupportedVersionsUtil.getSupport(Datastore.PostgreSQL).endOfLife,
    ).toEqual([
      { version: "13", date: "2025-11-13" },
      { version: "14", date: "2026-11-12" },
      { version: "15", date: "2027-11-11" },
      { version: "16", date: "2028-11-09" },
      { version: "17", date: "2029-11-08" },
      { version: "18", date: "2030-11-14" },
    ]);
  });

  test("a new install's PostgreSQL has an end of life on record, years ahead of the oldest one's", () => {
    const postgres: DatastoreSupport = SupportedVersionsUtil.getSupport(
      Datastore.PostgreSQL,
    );

    expect(
      SupportedVersionsUtil.getEndOfLife(
        Datastore.PostgreSQL,
        postgres.recommended,
      ),
    ).not.toBeNull();
    expect(
      SupportedVersionsUtil.getEndOfLife(
        Datastore.PostgreSQL,
        postgres.minimum,
      )! <
        SupportedVersionsUtil.getEndOfLife(
          Datastore.PostgreSQL,
          postgres.recommended,
        )!,
    ).toBe(true);
  });
});

describe("a version as a datastore writes it", () => {
  test.each([
    [Datastore.PostgreSQL, "15.10 (Debian 15.10-1.pgdg120+1)", "15"],
    [Datastore.PostgreSQL, "17.2", "17"],
    [Datastore.PostgreSQL, "16beta1", "16"],
    [Datastore.ClickHouse, "26.8.80.15", "26.8"],
    [Datastore.ClickHouse, "25.12.1.649", "25.12"],
    [Datastore.Valkey, "9.1.0", "9.1"],
    [Datastore.Valkey, "v8.0.2", "8.0"],
  ])(
    "%s %s compares as %s",
    (datastore: Datastore, written: string, comparable: string) => {
      expect(SupportedVersionsUtil.getComparable(datastore, written)).toBe(
        comparable,
      );
    },
  );

  test.each([
    [Datastore.PostgreSQL, ""],
    [Datastore.PostgreSQL, "PostgreSQL"],
    [Datastore.ClickHouse, "26"],
    [Datastore.Valkey, "9"],
    [Datastore.Valkey, null],
    [Datastore.Valkey, 9.1],
  ])("%s %p is no version", (datastore: Datastore, written: unknown) => {
    expect(SupportedVersionsUtil.getComparable(datastore, written)).toBeNull();
  });

  test("compares number by number, a missing one as 0", () => {
    expect(SupportedVersionsUtil.compare("15", "17")).toBeLessThan(0);
    expect(SupportedVersionsUtil.compare("26.10", "26.7")).toBeGreaterThan(0);
    expect(SupportedVersionsUtil.compare("9.1", "9.1")).toBe(0);
    expect(SupportedVersionsUtil.compare("9", "9.0")).toBe(0);
  });

  test("an end of life is found by the version as it compares, and none for a version without one", () => {
    expect(SupportedVersionsUtil.getEndOfLife(Datastore.PostgreSQL, "15")).toBe(
      "2027-11-11",
    );
    expect(
      SupportedVersionsUtil.getEndOfLife(Datastore.PostgreSQL, "12"),
    ).toBeNull();
    expect(
      SupportedVersionsUtil.getEndOfLife(Datastore.ClickHouse, "26.7"),
    ).toBe("2026-10-24");
    expect(
      SupportedVersionsUtil.getEndOfLife(Datastore.ClickHouse, "26.8"),
    ).toBeNull();
  });
});

describe(`an end of life is worth a warning from ${END_OF_LIFE_WARNING_MONTHS} months before it`, () => {
  test.each([
    // The acceptance's day: PostgreSQL 15 is worth moving off from 11 May 2027.
    ["2027-11-11", "2027-05-11"],
    ["2028-11-09", "2028-05-09"],
    ["2026-03-15", "2025-09-15"],
    // A day the month has not is its last.
    ["2027-08-31", "2027-02-28"],
    ["2028-08-31", "2028-02-29"],
  ])("%s: from %s", (endOfLife: string, warning: string) => {
    expect(SupportedVersionsUtil.getEndOfLifeWarningDate(endOfLife)).toBe(
      warning,
    );
  });
});
