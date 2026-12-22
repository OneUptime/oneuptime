import BadDataException from "../../../Types/Exception/BadDataException";
import {
  getRecordNumber,
  MAX_SERIES_FINGERPRINT_LENGTH,
  MAX_SERIES_OPEN_RECORDS_FINGERPRINTS,
  MonitorSeriesOpenRecordsRequest,
  readMonitorSeriesOpenRecordsAnswer,
  readMonitorSeriesOpenRecordsRequest,
} from "../../../Types/Monitor/MonitorSeriesOpenRecords";
import ObjectID from "../../../Types/ObjectID";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT THE SERIES CARD ASKS, AND WHAT IT READS OF THE ANSWER (#12680).
 *
 * The card asks POST /monitor/series-open-records for the open incidents or
 * alerts of the series it lists, and is answered each record with the
 * listed series it is open for. Held here: what a request may name, and
 * what the card takes from an answer.
 */

const MONITOR_ID: string = "12680000-0000-4000-8000-000000000001";
const RECORD_ID: string = "12680000-0000-4000-8000-0000000000aa";

describe("readMonitorSeriesOpenRecordsRequest", () => {
  test("reads the monitor, the kind and the series, each series once in the order asked", () => {
    const request: MonitorSeriesOpenRecordsRequest =
      readMonitorSeriesOpenRecordsRequest({
        monitorId: MONITOR_ID,
        kind: "Incident",
        fingerprints: ["pod-b", "pod-a", "pod-b"],
      });

    expect(request.monitorId.toString()).toBe(MONITOR_ID);
    expect(request.kind).toBe("Incident");
    expect(request.fingerprints).toEqual(["pod-b", "pod-a"]);

    expect(
      readMonitorSeriesOpenRecordsRequest({
        monitorId: MONITOR_ID,
        kind: "Alert",
        fingerprints: [],
      }),
    ).toEqual({
      monitorId: new ObjectID(MONITOR_ID),
      kind: "Alert",
      fingerprints: [],
    });
  });

  test("takes as many series as the card can list, and room besides", () => {
    const fingerprints: Array<string> = Array.from(
      { length: MAX_SERIES_OPEN_RECORDS_FINGERPRINTS },
      (_: unknown, index: number): string => {
        return (
          "f".repeat(MAX_SERIES_FINGERPRINT_LENGTH - 4) + `${1000 + index}`
        );
      },
    );

    expect(
      readMonitorSeriesOpenRecordsRequest({
        monitorId: MONITOR_ID,
        kind: "Alert",
        fingerprints,
      }).fingerprints,
    ).toHaveLength(MAX_SERIES_OPEN_RECORDS_FINGERPRINTS);
  });

  test.each([
    ["no body", undefined],
    ["a list for a body", []],
    ["no monitor", { kind: "Incident", fingerprints: ["pod-a"] }],
    [
      "a monitor that is not an id",
      { monitorId: "pod-a", kind: "Incident", fingerprints: ["pod-a"] },
    ],
    ["no kind", { monitorId: MONITOR_ID, fingerprints: ["pod-a"] }],
    [
      "a kind that is neither",
      { monitorId: MONITOR_ID, kind: "Episode", fingerprints: ["pod-a"] },
    ],
    ["no series", { monitorId: MONITOR_ID, kind: "Incident" }],
    [
      "series that are not a list",
      { monitorId: MONITOR_ID, kind: "Incident", fingerprints: "pod-a" },
    ],
    [
      "more series than any card lists",
      {
        monitorId: MONITOR_ID,
        kind: "Incident",
        fingerprints: Array.from(
          { length: MAX_SERIES_OPEN_RECORDS_FINGERPRINTS + 1 },
          (_: unknown, index: number): string => {
            return `pod-${index}`;
          },
        ),
      },
    ],
    [
      "an empty fingerprint",
      { monitorId: MONITOR_ID, kind: "Incident", fingerprints: [""] },
    ],
    [
      "a fingerprint that is not text",
      { monitorId: MONITOR_ID, kind: "Incident", fingerprints: [42] },
    ],
    [
      "a fingerprint longer than any",
      {
        monitorId: MONITOR_ID,
        kind: "Incident",
        fingerprints: ["f".repeat(MAX_SERIES_FINGERPRINT_LENGTH + 1)],
      },
    ],
  ])("%s is refused, saying what is wrong", (_: string, body: unknown) => {
    expect(() => {
      return readMonitorSeriesOpenRecordsRequest(body);
    }).toThrow(BadDataException);
  });
});

describe("readMonitorSeriesOpenRecordsAnswer", () => {
  test("reads each record with the listed series it is open for, in the answer's order", () => {
    expect(
      readMonitorSeriesOpenRecordsAnswer({
        records: [
          {
            _id: RECORD_ID,
            number: "INC-7",
            fingerprints: ["pod-51", "pod-52"],
          },
        ],
      }),
    ).toEqual([
      { _id: RECORD_ID, number: "INC-7", fingerprints: ["pod-51", "pod-52"] },
    ]);
  });

  test("leaves out what is not a record, and series that are not text", () => {
    expect(
      readMonitorSeriesOpenRecordsAnswer({
        records: [
          null,
          "INC-7",
          [RECORD_ID],
          { number: "INC-1", fingerprints: ["pod-a"] },
          { _id: "not-an-id", number: "INC-2", fingerprints: ["pod-a"] },
          { _id: RECORD_ID, number: "INC-3", fingerprints: [] },
          { _id: RECORD_ID, number: "INC-4" },
          { _id: RECORD_ID, number: 5, fingerprints: ["pod-a", 6, ""] },
        ],
      }),
    ).toEqual([{ _id: RECORD_ID, number: "", fingerprints: ["pod-a"] }]);

    expect(readMonitorSeriesOpenRecordsAnswer(undefined)).toEqual([]);
    expect(readMonitorSeriesOpenRecordsAnswer({})).toEqual([]);
    expect(readMonitorSeriesOpenRecordsAnswer({ records: {} })).toEqual([]);
    expect(readMonitorSeriesOpenRecordsAnswer([RECORD_ID])).toEqual([]);
  });
});

describe("getRecordNumber", () => {
  test("is the number as the project writes it, else # and the number", () => {
    expect(getRecordNumber({ numberWithPrefix: "INC-12", number: 12 })).toBe(
      "INC-12",
    );
    expect(getRecordNumber({ number: 12 })).toBe("#12");
    expect(getRecordNumber({ number: 0 })).toBe("#0");
    expect(getRecordNumber({})).toBe("");
  });
});
