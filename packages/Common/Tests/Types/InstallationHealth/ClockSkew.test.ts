import { describe, expect, test } from "@jest/globals";
import ClockSkewUtil, {
  CLOCK_SKEW_FIX_MS,
  CLOCK_SKEW_WARN_MS,
  ClockReading,
  ClockSource,
} from "../../../Types/InstallationHealth/ClockSkew";

/*
 * WHETHER THE CLOCKS ONEUPTIME COMPARES AGREE (#12781): each datastore's
 * clock against the app's that checked, right to within half the read's
 * round trip, so only what is past that counts.
 */

function reading(
  source: ClockSource,
  offsetMs: number,
  roundTripMs: number = 4,
): ClockReading {
  return { source: source, offsetMs: offsetMs, roundTripMs: roundTripMs };
}

describe("how far apart a reading proves two clocks are", () => {
  test("its offset, less half the round trip it could be off by", () => {
    expect(
      ClockSkewUtil.getProvenSkewMs(reading(ClockSource.Postgres, -45_000, 10)),
    ).toBe(44_995);
    expect(
      ClockSkewUtil.getProvenSkewMs(reading(ClockSource.Postgres, 3_000, 10)),
    ).toBe(2_995);
  });

  test("never less than nothing: a slow read proves little", () => {
    expect(
      ClockSkewUtil.getProvenSkewMs(reading(ClockSource.Valkey, 900, 4_000)),
    ).toBe(0);
  });
});

describe("the verdict", () => {
  test("clocks that agree, to within the thresholds, are no verdict", () => {
    expect(
      ClockSkewUtil.getVerdict([
        reading(ClockSource.Postgres, 300),
        reading(ClockSource.Clickhouse, -1_200),
        reading(ClockSource.Valkey, 2),
      ]),
    ).toBeNull();
    expect(ClockSkewUtil.getVerdict([])).toBeNull();
  });

  test("the app 45 seconds ahead of PostgreSQL is something to fix, naming both", () => {
    expect(
      ClockSkewUtil.getVerdict([
        reading(ClockSource.Postgres, -45_000),
        reading(ClockSource.Valkey, 10),
      ]),
    ).toEqual({
      source: ClockSource.Postgres,
      skewMs: 44_998,
      isAppAhead: true,
      isFix: true,
    });
  });

  test(`past ${CLOCK_SKEW_WARN_MS} ms it is worth a look, past ${CLOCK_SKEW_FIX_MS} ms something to fix`, () => {
    expect(
      ClockSkewUtil.getVerdict([reading(ClockSource.Clickhouse, 5_000)]),
    ).toEqual({
      source: ClockSource.Clickhouse,
      skewMs: 4_998,
      isAppAhead: false,
      isFix: false,
    });
    expect(
      ClockSkewUtil.getVerdict([
        reading(ClockSource.Clickhouse, CLOCK_SKEW_FIX_MS + 2),
      ])?.isFix,
    ).toBe(false);
    expect(
      ClockSkewUtil.getVerdict([
        reading(ClockSource.Clickhouse, CLOCK_SKEW_FIX_MS + 3),
      ])?.isFix,
    ).toBe(true);
  });

  test("a read so slow it could explain the difference is never a false alarm", () => {
    expect(
      ClockSkewUtil.getVerdict([reading(ClockSource.Postgres, 3_000, 2_400)]),
    ).toBeNull();
  });

  test("the pair furthest apart is the one named", () => {
    expect(
      ClockSkewUtil.getVerdict([
        reading(ClockSource.Valkey, 4_000),
        reading(ClockSource.QueueValkey, -90_000),
        reading(ClockSource.Postgres, 8_000),
      ])?.source,
    ).toBe(ClockSource.QueueValkey);
  });
});

describe("how far apart, as a finding says it", () => {
  test("the nearest second under a minute, then whole minutes, hours and days", () => {
    expect(ClockSkewUtil.getAmount(44_998)).toEqual({
      unit: "second",
      count: 45,
    });
    expect(ClockSkewUtil.getAmount(59_400)).toEqual({
      unit: "second",
      count: 59,
    });
    expect(ClockSkewUtil.getAmount(59_600)).toEqual({
      unit: "minute",
      count: 1,
    });
    expect(ClockSkewUtil.getAmount(90_000)).toEqual({
      unit: "minute",
      count: 1,
    });
    expect(ClockSkewUtil.getAmount(2 * 60 * 60 * 1000 + 5)).toEqual({
      unit: "hour",
      count: 2,
    });
  });
});

describe("readings as they were written", () => {
  test("are read strictly", () => {
    expect(
      ClockSkewUtil.parseReadings([
        reading(ClockSource.Postgres, -45_000),
        { source: "mysql", offsetMs: 1, roundTripMs: 1 },
        { source: ClockSource.Valkey, offsetMs: "far", roundTripMs: 1 },
        { source: ClockSource.Valkey, offsetMs: 1, roundTripMs: -1 },
        null,
      ]),
    ).toEqual([reading(ClockSource.Postgres, -45_000)]);
    expect(ClockSkewUtil.parseReadings("none")).toBeNull();
  });
});
