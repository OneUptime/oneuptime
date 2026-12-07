import DatabaseBaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";

/*
 * WHETHER A WRITE WOULD CHANGE A ROW.
 *
 * Discovery and the cloud reads find the same stores, and the same grants on
 * them, over and over: every quarter of an hour, every read. Writing each
 * one back whether or not anything changed rewrote every row on every pass -
 * a new row version, its WAL and its dead tuple each time (#12346, #12363).
 * So what a source says of a row is compared with what the row holds, and
 * only the columns that differ are written.
 *
 * Compared as the database keeps them: an id by its text, a time to the
 * millisecond, a JSON value by its content - its keys in any order, a key
 * whose value is undefined absent, as JSON.stringify leaves it out of what
 * is stored - and a bigint read back as text by its number. Never "the same"
 * when in doubt: a column that compares as changed is only written again,
 * while one taken for the same would be left wrong.
 */

// A value as it reads back from its column, to compare: JSON, keys sorted.
function storedForm(value: unknown): unknown {
  if (value === undefined || value === null) {
    return null;
  }

  if (value instanceof ObjectID) {
    return value.toString();
  }

  if (value instanceof Date) {
    return Number.isNaN(value.getTime()) ? null : value.toISOString();
  }

  if (typeof value === "number") {
    // JSON keeps no NaN or Infinity: they are stored as null.
    return Number.isFinite(value) ? value : null;
  }

  if (Array.isArray(value)) {
    return value.map((item: unknown): unknown => {
      // JSON writes an undefined item of a list as null.
      return storedForm(item);
    });
  }

  if (typeof value === "object") {
    const sorted: Record<string, unknown> = {};

    for (const key of Object.keys(value as Record<string, unknown>).sort()) {
      const item: unknown = (value as Record<string, unknown>)[key];

      // JSON leaves out a key whose value is undefined, or a function.
      if (item === undefined || typeof item === "function") {
        continue;
      }

      sorted[key] = storedForm(item);
    }

    return sorted;
  }

  return value;
}

// Whether a time and a time written as text are the same moment.
function isSameTime(time: Date, text: string): boolean {
  const parsed: number = new Date(text).getTime();

  return Number.isFinite(parsed) && parsed === time.getTime();
}

// Whether a column holding `stored` already holds what `wanted` would write.
export function isSameStoredValue(wanted: unknown, stored: unknown): boolean {
  // A bigint column can read back as text.
  if (typeof wanted === "number" && typeof stored === "string") {
    return stored.trim() !== "" && Number(stored) === wanted;
  }

  // A time, one side of it as text.
  if (wanted instanceof Date && typeof stored === "string") {
    return isSameTime(wanted, stored);
  }

  if (stored instanceof Date && typeof wanted === "string") {
    return isSameTime(stored, wanted);
  }

  return (
    JSON.stringify(storedForm(wanted)) === JSON.stringify(storedForm(stored))
  );
}

/*
 * The columns of `wanted` whose value `row` does not hold already: what a
 * write of them must carry. A column `wanted` leaves undefined is not
 * written, so it is never a change. `compare` decides a column by a rule of
 * its own: a posture whose facts are the same but whose readAt moved, say.
 */
export function getChangedColumns(data: {
  wanted: JSONObject;
  row: DatabaseBaseModel;
  compare?:
    | Record<string, (wanted: unknown, stored: unknown) => boolean>
    | undefined;
}): JSONObject {
  // As read: getColumnValue would give null for false, 0 and "".
  const row: Record<string, unknown> = data.row as unknown as Record<
    string,
    unknown
  >;
  const changed: JSONObject = {};

  for (const [column, value] of Object.entries(data.wanted)) {
    if (value === undefined) {
      continue;
    }

    const isSame: (wanted: unknown, stored: unknown) => boolean =
      data.compare?.[column] || isSameStoredValue;

    if (!isSame(value, row[column])) {
      changed[column] = value;
    }
  }

  return changed;
}

// A posture without the time it was read: the facts, to compare.
export function withoutReadAt(posture: unknown): unknown {
  if (!posture || typeof posture !== "object" || Array.isArray(posture)) {
    return posture;
  }

  const facts: Record<string, unknown> = {
    ...(posture as Record<string, unknown>),
  };

  delete facts["readAt"];

  return facts;
}

// Whether two postures say the same facts, whenever each was read.
export function isSamePostureFacts(wanted: unknown, stored: unknown): boolean {
  return isSameStoredValue(withoutReadAt(wanted), withoutReadAt(stored));
}

// Whether a row was marked seen at `since` or later.
export function isSeenSince(
  lastSeenAt: Date | string | null | undefined,
  since: Date,
): boolean {
  if (!lastSeenAt) {
    return false;
  }

  const seenAt: number = new Date(lastSeenAt).getTime();

  return Number.isFinite(seenAt) && seenAt >= since.getTime();
}
