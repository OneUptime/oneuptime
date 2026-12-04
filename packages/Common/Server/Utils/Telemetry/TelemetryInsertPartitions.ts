import { JSONObject } from "../../../Types/JSON";

/*
 * HOW MANY PARTITIONS A SUBMISSION'S ROWS FALL IN (#12716).
 *
 * The telemetry tables are partitioned by the day (or month) of a time
 * column - `toYYYYMMDD(time)`, `toYYYYMM(startTime)` - and ClickHouse writes
 * an insert's rows as a part for each partition they fall in, refusing an
 * insert whose rows fall in more than max_partitions_per_insert_block. Rows
 * reach the fan-in writer as the text ClickHouse is sent
 * ("2025-01-01 12:00:00.000000000"), which it reads in the column's time
 * zone and partitions in the same one, so a time's first ten characters
 * name its day's partition, and its first seven its month's.
 *
 * Telemetry of today falls in a day or two. Rows a collector back-fills can
 * fall in hundreds, and the fan-in writer inserts those apart from other
 * submissions' rows (TelemetryFanInWriter.submit). This reads, of a
 * submission's rows, whether they are such rows, and if so slices them so
 * no insert writes more partitions than one may.
 */

/*
 * The partitions ClickHouse lets one insert write unless told otherwise
 * (max_partitions_per_insert_block's default). Rows that fall in no more
 * may be merged into one insert with other submissions' rows.
 */
export const MERGEABLE_MAX_PARTITIONS: number = 100;

// The column a table is partitioned by, and how much of a time names its partition.
export interface RowsPartition {
  column: string;
  unit: "day" | "month";
  // "2025-01-01" for a day, "2025-01" for a month.
  keyLength: number;
}

const PARTITION_KEY: RegExp =
  /^\s*(toYYYYMMDD|toYYYYMM)\(\s*([A-Za-z_][A-Za-z0-9_]*)\s*\)\s*$/;

const DAY: RegExp = /^(\d{4})-(\d{2})-(\d{2})/;
const MONTH: RegExp = /^(\d{4})-(\d{2})/;

const DAY_IN_MS: number = 24 * 60 * 60 * 1000;

/*
 * The column and unit of a partition key by day or month of one time
 * column; null for any other key, whose rows this never slices.
 */
export function getRowsPartition(
  partitionKey: string | undefined,
): RowsPartition | null {
  const match: RegExpExecArray | null = PARTITION_KEY.exec(partitionKey || "");

  if (!match) {
    return null;
  }

  return match[1] === "toYYYYMMDD"
    ? { column: match[2]!, unit: "day", keyLength: 10 }
    : { column: match[2]!, unit: "month", keyLength: 7 };
}

/*
 * The days or months from the earliest time to the latest, both counted:
 * the most partitions rows between them can fall in. Null when either does
 * not read as a date.
 */
function partitionsBetween(
  earliest: string,
  latest: string,
  partition: RowsPartition,
): number | null {
  if (partition.unit === "day") {
    const from: RegExpExecArray | null = DAY.exec(earliest);
    const to: RegExpExecArray | null = DAY.exec(latest);

    if (!from || !to) {
      return null;
    }

    const days: number =
      (Date.UTC(Number(to[1]), Number(to[2]) - 1, Number(to[3])) -
        Date.UTC(Number(from[1]), Number(from[2]) - 1, Number(from[3]))) /
      DAY_IN_MS;

    return Number.isFinite(days) ? Math.round(days) + 1 : null;
  }

  const from: RegExpExecArray | null = MONTH.exec(earliest);
  const to: RegExpExecArray | null = MONTH.exec(latest);

  if (!from || !to) {
    return null;
  }

  return (
    (Number(to[1]) - Number(from[1])) * 12 +
    (Number(to[2]) - Number(from[2])) +
    1
  );
}

/*
 * The rows, in slices that each fall in at most `sliceMaxPartitions`
 * partitions, every partition's rows in one slice; or null when they fall
 * in no more than `mergeableMaxPartitions`, and may be merged with other
 * submissions' rows. A row whose time is not text counts as one partition
 * more (ClickHouse stores a missing time as its default).
 *
 * Telemetry of today costs two string comparisons a row: the earliest and
 * latest time are read first, and rows are grouped by partition only when
 * they span more partitions than may be merged.
 */
export function sliceRowsByPartition(data: {
  rows: ReadonlyArray<JSONObject>;
  partition: RowsPartition | null;
  mergeableMaxPartitions: number;
  sliceMaxPartitions: number;
}): Array<Array<JSONObject>> | null {
  const partition: RowsPartition | null = data.partition;

  if (!partition) {
    return null;
  }

  let earliest: string | null = null;
  let latest: string | null = null;

  for (const row of data.rows) {
    const time: unknown = row[partition.column];

    if (typeof time !== "string") {
      continue;
    }

    if (earliest === null || time < earliest) {
      earliest = time;
    }

    if (latest === null || time > latest) {
      latest = time;
    }
  }

  if (earliest === null || latest === null) {
    return null;
  }

  const spanned: number | null = partitionsBetween(earliest, latest, partition);

  // One more for rows whose time is not text, if any are.
  if (spanned !== null && spanned + 1 <= data.mergeableMaxPartitions) {
    return null;
  }

  const rowsByPartition: Map<string, Array<JSONObject>> = new Map();

  for (const row of data.rows) {
    const time: unknown = row[partition.column];
    const key: string =
      typeof time === "string" ? time.substring(0, partition.keyLength) : "";

    let rows: Array<JSONObject> | undefined = rowsByPartition.get(key);

    if (!rows) {
      rows = [];
      rowsByPartition.set(key, rows);
    }

    rows.push(row);
  }

  if (rowsByPartition.size <= data.mergeableMaxPartitions) {
    return null;
  }

  const keys: Array<string> = Array.from(rowsByPartition.keys()).sort();
  const slices: Array<Array<JSONObject>> = [];
  const sliceMaxPartitions: number = Math.max(1, data.sliceMaxPartitions);

  for (
    let start: number = 0;
    start < keys.length;
    start += sliceMaxPartitions
  ) {
    const slice: Array<JSONObject> = [];

    for (const key of keys.slice(start, start + sliceMaxPartitions)) {
      for (const row of rowsByPartition.get(key)!) {
        slice.push(row);
      }
    }

    slices.push(slice);
  }

  return slices;
}
