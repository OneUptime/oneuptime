import { jest } from "@jest/globals";
import ObjectID from "Common/Types/ObjectID";
import PositiveNumber from "Common/Types/PositiveNumber";

/*
 * In-memory stand-ins for what the customer access code (#13779) keeps in
 * Postgres: the activity a license's customer was sent or did, and the
 * links to its license page. A suite mocks the services with these, from
 * its jest.mock factory through jest.requireActual, and reads the same
 * instances by importing this file.
 *
 * Like the database, the activity store refuses a second row with the same
 * license and dedup key (the unique index the migration makes), with the
 * Postgres error code a unique violation carries; rows without a key never
 * collide.
 */

type AsyncMockFunction = (...args: Array<unknown>) => Promise<unknown>;

export const UNIQUE_VIOLATION: string = "23505";

export interface StoredRow {
  _id: string;
  createdAt: Date;
  [key: string]: unknown;
}

let currentTime: Date = new Date("2026-09-02T12:00:00.000Z");

// The time rows are created at, as the database would stamp them.
export const setStoreTime: (time: Date) => void = (time: Date): void => {
  currentTime = time;
};

const copyFields: (model: unknown) => Record<string, unknown> = (
  model: unknown,
): Record<string, unknown> => {
  const fields: Record<string, unknown> = {};

  for (const [key, value] of Object.entries(model as Record<string, unknown>)) {
    if (value !== undefined && typeof value !== "function") {
      fields[key] = value;
    }
  }

  return fields;
};

interface RawCondition {
  _type: string;
  _getSql?: ((alias: string) => string) | undefined;
  _objectLiteralParameters?: Record<string, unknown> | undefined;
}

const comparable: (value: unknown) => number | string = (
  value: unknown,
): number | string => {
  if (value instanceof Date) {
    return value.getTime();
  }

  return typeof value === "number" ? value : String(value);
};

/*
 * A query's value against a stored one: a value by what it reads as, and
 * a QueryHelper condition (TypeORM's Raw: IS NULL, IS NOT NULL, >, <) by
 * the SQL it writes.
 */
const sameValue: (stored: unknown, wanted: unknown) => boolean = (
  stored: unknown,
  wanted: unknown,
): boolean => {
  const condition: RawCondition = wanted as RawCondition;

  if (
    wanted &&
    typeof wanted === "object" &&
    condition._type === "raw" &&
    typeof condition._getSql === "function"
  ) {
    const sql: string = condition._getSql("x");

    if (sql.includes("IS NOT NULL")) {
      return stored !== undefined && stored !== null;
    }

    if (sql.includes("IS NULL")) {
      return stored === undefined || stored === null;
    }

    const compared: RegExpMatchArray | null = sql.match(/x (>|<) :(\w+)/);

    if (compared) {
      const value: unknown = condition._objectLiteralParameters?.[compared[2]!];

      if (stored === undefined || stored === null) {
        return false;
      }

      return compared[1] === ">"
        ? comparable(stored) > comparable(value)
        : comparable(stored) < comparable(value);
    }

    throw new Error(`The fake store cannot answer ${sql}`);
  }

  if (wanted instanceof Date) {
    return stored instanceof Date && stored.getTime() === wanted.getTime();
  }

  if (wanted && typeof wanted === "object") {
    return String(stored) === String(wanted);
  }

  return stored === wanted;
};

const matches: (
  row: StoredRow,
  query: Record<string, unknown> | undefined,
) => boolean = (
  row: StoredRow,
  query: Record<string, unknown> | undefined,
): boolean => {
  for (const [key, wanted] of Object.entries(query || {})) {
    if (!sameValue(row[key], wanted)) {
      return false;
    }
  }

  return true;
};

export class FakeStore {
  public rows: Array<StoredRow> = [];
  private nextId: number = 1;
  // The column pair a unique index holds, if any.
  private uniqueOn: [string, string] | null;

  public create: ReturnType<typeof jest.fn<AsyncMockFunction>>;
  public updateOneById: ReturnType<typeof jest.fn<AsyncMockFunction>>;
  public updateBy: ReturnType<typeof jest.fn<AsyncMockFunction>>;
  public findBy: ReturnType<typeof jest.fn<AsyncMockFunction>>;
  public findOneBy: ReturnType<typeof jest.fn<AsyncMockFunction>>;
  public countBy: ReturnType<typeof jest.fn<AsyncMockFunction>>;

  public constructor(uniqueOn: [string, string] | null) {
    this.uniqueOn = uniqueOn;

    this.create = jest.fn<AsyncMockFunction>(
      async (...args: Array<unknown>): Promise<unknown> => {
        const data: Record<string, unknown> = copyFields(
          (args[0] as { data: unknown }).data,
        );

        if (this.uniqueOn) {
          const [first, second] = this.uniqueOn;

          if (
            data[second] !== undefined &&
            data[second] !== null &&
            this.rows.some((row: StoredRow): boolean => {
              return (
                String(row[first]) === String(data[first]) &&
                row[second] === data[second]
              );
            })
          ) {
            throw Object.assign(
              new Error("duplicate key value violates unique constraint"),
              { postgresErrorCode: UNIQUE_VIOLATION },
            );
          }
        }

        const id: string = `00000000-0000-4000-8000-${String(this.nextId++).padStart(12, "0")}`;
        const row: StoredRow = {
          ...data,
          _id: id,
          createdAt: new Date(currentTime.getTime()),
        };

        this.rows.push(row);

        return { ...row, id: new ObjectID(id) };
      },
    );

    this.updateOneById = jest.fn<AsyncMockFunction>(
      async (...args: Array<unknown>): Promise<unknown> => {
        const { id, data } = args[0] as {
          id: ObjectID;
          data: Record<string, unknown>;
        };
        const row: StoredRow | undefined = this.rows.find(
          (candidate: StoredRow): boolean => {
            return candidate._id === id.toString();
          },
        );

        if (row) {
          Object.assign(row, data);
        }

        return undefined;
      },
    );

    this.updateBy = jest.fn<AsyncMockFunction>(
      async (...args: Array<unknown>): Promise<unknown> => {
        const { query, data } = args[0] as {
          query: Record<string, unknown>;
          data: Record<string, unknown>;
        };
        let count: number = 0;

        for (const row of this.rows) {
          if (matches(row, query)) {
            Object.assign(row, data);
            count++;
          }
        }

        return count;
      },
    );

    this.findBy = jest.fn<AsyncMockFunction>(
      async (...args: Array<unknown>): Promise<unknown> => {
        const { query } = args[0] as { query: Record<string, unknown> };

        return this.rows
          .filter((row: StoredRow): boolean => {
            return matches(row, query);
          })
          .sort((a: StoredRow, b: StoredRow): number => {
            return b.createdAt.getTime() - a.createdAt.getTime();
          })
          .map((row: StoredRow): unknown => {
            return { ...row, id: new ObjectID(row._id) };
          });
      },
    );

    this.findOneBy = jest.fn<AsyncMockFunction>(
      async (...args: Array<unknown>): Promise<unknown> => {
        const { query } = args[0] as { query: Record<string, unknown> };
        // Newest first, as the code that reads one asks for.
        const row: StoredRow | undefined = [...this.rows]
          .sort((a: StoredRow, b: StoredRow): number => {
            return b.createdAt.getTime() - a.createdAt.getTime();
          })
          .find((candidate: StoredRow): boolean => {
            return matches(candidate, query);
          });

        return row ? { ...row, id: new ObjectID(row._id) } : null;
      },
    );

    this.countBy = jest.fn<AsyncMockFunction>(
      async (...args: Array<unknown>): Promise<unknown> => {
        const { query } = args[0] as { query: Record<string, unknown> };

        return new PositiveNumber(
          this.rows.filter((row: StoredRow): boolean => {
            return matches(row, query);
          }).length,
        );
      },
    );
  }

  public reset(): void {
    this.rows = [];
    this.nextId = 1;
    this.create.mockClear();
    this.updateOneById.mockClear();
    this.updateBy.mockClear();
    this.findBy.mockClear();
    this.findOneBy.mockClear();
    this.countBy.mockClear();
  }

  public byField(field: string, value: unknown): Array<StoredRow> {
    return this.rows.filter((row: StoredRow): boolean => {
      return String(row[field]) === String(value);
    });
  }
}

// What a license's customer was sent and did: unique per license and key.
export const fakeActivities: FakeStore = new FakeStore([
  "enterpriseLicenseId",
  "dedupKey",
]);

// The links to the license page.
export const fakeAccessLinks: FakeStore = new FakeStore(null);

export const resetFakeStores: () => void = (): void => {
  fakeActivities.reset();
  fakeAccessLinks.reset();
};

// The 64 hex characters of a page link's token, from the link.
export const tokenOfPageUrl: (url: string) => string = (
  url: string,
): string => {
  const match: RegExpMatchArray | null = url.match(
    /\/accounts\/enterprise-license\/([0-9a-f]+)$/,
  );

  if (!match) {
    throw new Error(`Not a license page link: ${url}`);
  }

  return match[1]!;
};
