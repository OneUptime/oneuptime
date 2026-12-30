import { describe, expect, test } from "@jest/globals";
import HostCollectionMethod from "../../../Types/HostCollection/HostCollectionMethod";
import {
  LONGEST_SILENT_AFTER_MS,
  ProbeReadRecord,
  ReportingSource,
  getReadingsCountedTo,
  getSilentAfterMs,
} from "../../../Types/Probe/ProbeReadings";

const MINUTE: number = 60 * 1000;
const NOW: Date = new Date("2026-11-02T10:00:00.000Z");

describe("how long something may send nothing", () => {
  test.each([
    [{ collectionMethod: HostCollectionMethod.Collector }, 15],
    [
      {
        collectionMethod: HostCollectionMethod.Collector,
        collectionIntervalInMinutes: 60,
      },
      15,
    ],
    [{ collectionMethod: HostCollectionMethod.Probe }, 15],
    [
      {
        collectionMethod: HostCollectionMethod.Probe,
        collectionIntervalInMinutes: 5,
      },
      15,
    ],
    [
      {
        collectionMethod: HostCollectionMethod.Probe,
        collectionIntervalInMinutes: 30,
      },
      65,
    ],
    [
      {
        collectionMethod: HostCollectionMethod.Probe,
        collectionIntervalInMinutes: 60,
      },
      125,
    ],
  ] as Array<[ProbeReadRecord, number]>)(
    "%j: %i minutes",
    (record: ProbeReadRecord, minutes: number) => {
      expect(getSilentAfterMs(record)).toBe(minutes * MINUTE);
    },
  );

  test("nothing may send nothing for longer than what is read once an hour", () => {
    expect(LONGEST_SILENT_AFTER_MS).toBe(125 * MINUTE);
  });
});

describe("what the ages of a source's readings are counted to", () => {
  const LAST_REPORT: Date = new Date(NOW.getTime() - 25 * MINUTE);
  const SOURCE: ReportingSource = {
    collectionMethod: "Probe",
    otelCollectorStatus: "connected",
    lastSeenAt: LAST_REPORT,
  };

  test("the last report of one a probe reads, while it is connected", () => {
    expect(getReadingsCountedTo(SOURCE, NOW)).toEqual(LAST_REPORT);
    expect(
      getReadingsCountedTo(
        { ...SOURCE, lastSeenAt: LAST_REPORT.toISOString() },
        NOW,
      ),
    ).toEqual(LAST_REPORT);
  });

  test("now, for every other", () => {
    for (const other of [
      undefined,
      null,
      { ...SOURCE, collectionMethod: "Agent" },
      { ...SOURCE, otelCollectorStatus: "disconnected" },
      { ...SOURCE, lastSeenAt: null },
      // A clock that is ahead makes no reading of tomorrow.
      { ...SOURCE, lastSeenAt: new Date(NOW.getTime() + MINUTE) },
    ]) {
      expect(getReadingsCountedTo(other, NOW)).toEqual(NOW);
    }
  });
});
