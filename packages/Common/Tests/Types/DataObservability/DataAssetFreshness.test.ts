import { describe, expect, test } from "@jest/globals";
import DataAssetKind from "../../../Types/DataObservability/DataAssetKind";
import {
  DataAssetFreshness,
  getDataAssetFreshness,
  getDataAssetLateAt,
  getDataAssetLateBefore,
  MIN_LATENESS_SLACK_IN_SECONDS,
} from "../../../Types/DataObservability/DataAssetFreshness";

/*
 * FRESH OR LATE, AS THE CATALOG SHOWS IT.
 *
 * A table is late once it has gone twice its usual interval without a
 * change and at least fifteen minutes past it: a busy table is not late
 * after a quiet minute, and a nightly table is late the morning its load
 * does not come.
 */

const NOW: Date = new Date("2026-11-03T12:00:00.000Z");

function secondsAgo(seconds: number): Date {
  return new Date(NOW.getTime() - seconds * 1000);
}

describe("getDataAssetFreshness", () => {
  test("a table that changed within its usual interval is Fresh", () => {
    expect(
      getDataAssetFreshness({
        kind: DataAssetKind.Table,
        lastChangedAt: secondsAgo(3000),
        updateIntervalInSeconds: 3600,
        now: NOW,
      }).freshness,
    ).toBe(DataAssetFreshness.Fresh);
  });

  test("a table nobody reads is Not Watched, however long ago it was seen changing", () => {
    const table: Parameters<typeof getDataAssetFreshness>[0] = {
      kind: DataAssetKind.Table,
      lastCollectedAt: null,
      lastChangedAt: secondsAgo(30 * 24 * 3600),
      updateIntervalInSeconds: 3600,
      now: NOW,
    };

    expect(getDataAssetFreshness(table)).toEqual({
      freshness: DataAssetFreshness.NotWatched,
      lateAt: null,
      overdueBySeconds: 0,
    });
    expect(
      getDataAssetFreshness({ ...table, lastCollectedAt: NOW }).freshness,
    ).toBe(DataAssetFreshness.Late);
    expect(
      getDataAssetFreshness({ ...table, kind: DataAssetKind.View }).freshness,
    ).toBe(DataAssetFreshness.NotApplicable);
  });

  test("an hourly table is Late once two hours pass without a change", () => {
    const result: ReturnType<typeof getDataAssetFreshness> =
      getDataAssetFreshness({
        kind: DataAssetKind.Table,
        lastChangedAt: secondsAgo(7200 + 60),
        updateIntervalInSeconds: 3600,
        now: NOW,
      });

    expect(result.freshness).toBe(DataAssetFreshness.Late);
    expect(result.overdueBySeconds).toBe(60);
  });

  test("a table that changes every minute gets fifteen minutes' slack, not two minutes", () => {
    expect(
      getDataAssetFreshness({
        kind: DataAssetKind.Table,
        lastChangedAt: secondsAgo(10 * 60),
        updateIntervalInSeconds: 60,
        now: NOW,
      }).freshness,
    ).toBe(DataAssetFreshness.Fresh);

    expect(
      getDataAssetFreshness({
        kind: DataAssetKind.Table,
        lastChangedAt: secondsAgo(60 + MIN_LATENESS_SLACK_IN_SECONDS + 1),
        updateIntervalInSeconds: 60,
        now: NOW,
      }).freshness,
    ).toBe(DataAssetFreshness.Late);
  });

  test("without a last change or a learned interval, freshness is Unknown", () => {
    expect(
      getDataAssetFreshness({
        kind: DataAssetKind.Table,
        lastChangedAt: null,
        updateIntervalInSeconds: 3600,
        now: NOW,
      }).freshness,
    ).toBe(DataAssetFreshness.Unknown);

    expect(
      getDataAssetFreshness({
        kind: DataAssetKind.Table,
        lastChangedAt: secondsAgo(10),
        updateIntervalInSeconds: null,
        now: NOW,
      }).freshness,
    ).toBe(DataAssetFreshness.Unknown);
  });

  test("a view holds no rows of its own, so freshness does not apply", () => {
    expect(
      getDataAssetFreshness({
        kind: DataAssetKind.View,
        lastChangedAt: secondsAgo(999_999),
        updateIntervalInSeconds: 60,
        now: NOW,
      }).freshness,
    ).toBe(DataAssetFreshness.NotApplicable);
  });

  test("says when a fresh table will become late", () => {
    const lastChangedAt: Date = secondsAgo(100);

    expect(
      getDataAssetFreshness({
        kind: DataAssetKind.Table,
        lastChangedAt,
        updateIntervalInSeconds: 3600,
        now: NOW,
      }).lateAt?.getTime(),
    ).toBe(lastChangedAt.getTime() + 7200 * 1000);
  });
});

describe("getDataAssetLateBefore: the late tables, asked for by their lateAt (#12739)", () => {
  test("is a whole second before now: a table is late once it is a whole second past its lateAt", () => {
    expect(getDataAssetLateBefore(NOW)).toEqual(new Date(NOW.getTime() - 1000));
  });

  test("a lateAt at or before it is a late table, one after it is not - to the millisecond", () => {
    for (const [lateAgoMs, isLate] of [
      [0, false],
      [1, false],
      [999, false],
      [1000, true],
      [1001, true],
      [60_000, true],
    ] as Array<[number, boolean]>) {
      // An hourly table whose lateAt was lateAgoMs ago: two hours after its last change.
      const lastChangedAt: Date = new Date(
        NOW.getTime() - lateAgoMs - 7200 * 1000,
      );
      const lateAt: Date = getDataAssetLateAt({
        kind: DataAssetKind.Table,
        lastChangedAt,
        updateIntervalInSeconds: 3600,
      })!;

      expect({
        lateAgoMs,
        isAskedFor: lateAt.getTime() <= getDataAssetLateBefore(NOW).getTime(),
        isLate:
          getDataAssetFreshness({
            kind: DataAssetKind.Table,
            lastChangedAt,
            updateIntervalInSeconds: 3600,
            now: NOW,
          }).freshness === DataAssetFreshness.Late,
      }).toEqual({ lateAgoMs, isAskedFor: isLate, isLate });
    }
  });
});
