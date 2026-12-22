import BadDataException from "../Exception/BadDataException";
import ObjectID from "../ObjectID";

/*
 * THE OPEN INCIDENTS AND ALERTS OF A GROUPED MONITOR'S LISTED SERIES.
 *
 * The Series card on a grouped monitor's Overview (#10062) shows, beside
 * each series the last check read, the incident or alert open for it. An
 * evaluation opens records of their own for at most 50 series of a criteria
 * (#12327), and one more that stands for the rest: it keeps their
 * fingerprints (rolledUpSeriesFingerprints), and the monitor's evaluation
 * counts each of them as having that record open. The card read the open
 * records by their own series (seriesFingerprint IN the listed series), so
 * a series that such a record stood for showed none (#12680).
 *
 * The server answers it now: POST /monitor/series-open-records with the
 * monitor, the kind and the listed series answers each open record of that
 * kind with the listed series it is open for - its own, or those of them a
 * record standing for many holds - among the records the caller may read
 * (Server/Utils/Monitor/MonitorSeriesOpenRecordsQuery). One request for
 * each kind, as before, and never a record's whole list of series: such a
 * record can stand for thousands. Plain logic, free of React and of the API
 * client, so the server, the card and their tests share it.
 */

// Where the card asks, under the Monitor API's path.
export const MONITOR_SERIES_OPEN_RECORDS_PATH: string = "/series-open-records";

/*
 * The most series one request names. The card lists at most 50, the rows a
 * check keeps (MAX_SERIES_TABLE_ROWS): this leaves room.
 */
export const MAX_SERIES_OPEN_RECORDS_FINGERPRINTS: number = 100;

/*
 * The longest fingerprint a request may name. A series' is 16 hex
 * characters (MetricSeriesFingerprint): this leaves room.
 */
export const MAX_SERIES_FINGERPRINT_LENGTH: number = 256;

/*
 * How many open records of one kind are read for each listed series: one
 * per criteria that opens them is the most there can be.
 */
export const RECORDS_READ_PER_SERIES: number = 4;

export type MonitorSeriesOpenRecordKind = "Incident" | "Alert";

const KINDS: ReadonlyArray<MonitorSeriesOpenRecordKind> = ["Incident", "Alert"];

// What the card asks: the monitor, the kind, and the series it lists.
export interface MonitorSeriesOpenRecordsRequest {
  monitorId: ObjectID;
  kind: MonitorSeriesOpenRecordKind;
  // Each once, in the order asked.
  fingerprints: Array<string>;
}

/*
 * The request, read and checked: a monitor's id, a kind, and at most
 * MAX_SERIES_OPEN_RECORDS_FINGERPRINTS fingerprints, each a non-empty
 * string of at most MAX_SERIES_FINGERPRINT_LENGTH characters.
 */
export function readMonitorSeriesOpenRecordsRequest(
  body: unknown,
): MonitorSeriesOpenRecordsRequest {
  const request: Record<string, unknown> =
    body && typeof body === "object" && !Array.isArray(body)
      ? (body as Record<string, unknown>)
      : {};

  const monitorId: unknown = request["monitorId"];

  if (typeof monitorId !== "string" || !ObjectID.isValidUUID(monitorId)) {
    throw new BadDataException("The request must name the monitor by its id.");
  }

  const kind: unknown = request["kind"];

  if (!KINDS.includes(kind as MonitorSeriesOpenRecordKind)) {
    throw new BadDataException(
      "The request must name the kind of record: Incident or Alert.",
    );
  }

  const fingerprints: unknown = request["fingerprints"];

  if (!Array.isArray(fingerprints)) {
    throw new BadDataException(
      "The request must name the series by their fingerprints.",
    );
  }

  if (fingerprints.length > MAX_SERIES_OPEN_RECORDS_FINGERPRINTS) {
    throw new BadDataException(
      `A request may name at most ${MAX_SERIES_OPEN_RECORDS_FINGERPRINTS} series.`,
    );
  }

  for (const fingerprint of fingerprints) {
    if (
      typeof fingerprint !== "string" ||
      fingerprint.length === 0 ||
      fingerprint.length > MAX_SERIES_FINGERPRINT_LENGTH
    ) {
      throw new BadDataException(
        `Each series' fingerprint must be text of 1 to ${MAX_SERIES_FINGERPRINT_LENGTH} characters.`,
      );
    }
  }

  return {
    monitorId: new ObjectID(monitorId),
    kind: kind as MonitorSeriesOpenRecordKind,
    fingerprints: Array.from(new Set(fingerprints as Array<string>)),
  };
}

// An open record of the answer, with the listed series it is open for.
export interface MonitorSeriesOpenRecordJSON {
  _id: string;
  // Its number as the project writes it: "INC-12", "#12".
  number: string;
  /*
   * The listed series it is open for: its own, or those of them it stands
   * for when it stands for many. Only listed ones, never its whole list.
   */
  fingerprints: Array<string>;
}

// The answer: the open records, the newest first.
export interface MonitorSeriesOpenRecordsAnswerJSON {
  records: Array<MonitorSeriesOpenRecordJSON>;
}

// A record's number as the project writes it: its prefixed number, else "#" and the number.
export function getRecordNumber(data: {
  numberWithPrefix?: string | undefined;
  number?: number | undefined;
}): string {
  if (data.numberWithPrefix) {
    return data.numberWithPrefix;
  }

  return data.number !== undefined && data.number !== null
    ? `#${data.number}`
    : "";
}

/*
 * The records an answer names, in its order. Anything that is not one (no
 * id, an id that is not one, no series) is left out.
 */
export function readMonitorSeriesOpenRecordsAnswer(
  data: unknown,
): Array<MonitorSeriesOpenRecordJSON> {
  const records: unknown =
    data && typeof data === "object" && !Array.isArray(data)
      ? (data as Record<string, unknown>)["records"]
      : undefined;

  if (!Array.isArray(records)) {
    return [];
  }

  const read: Array<MonitorSeriesOpenRecordJSON> = [];

  for (const record of records) {
    if (!record || typeof record !== "object" || Array.isArray(record)) {
      continue;
    }

    const id: unknown = (record as Record<string, unknown>)["_id"];
    const number: unknown = (record as Record<string, unknown>)["number"];
    const fingerprints: unknown = (record as Record<string, unknown>)[
      "fingerprints"
    ];

    if (typeof id !== "string" || !ObjectID.isValidUUID(id)) {
      continue;
    }

    const series: Array<string> = Array.isArray(fingerprints)
      ? fingerprints.filter((fingerprint: unknown): fingerprint is string => {
          return typeof fingerprint === "string" && fingerprint.length > 0;
        })
      : [];

    if (series.length === 0) {
      continue;
    }

    read.push({
      _id: id,
      number: typeof number === "string" ? number : "",
      fingerprints: series,
    });
  }

  return read;
}
