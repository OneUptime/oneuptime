import InsightScanSchedule, {
  INSIGHT_PROJECT_SCAN_LEASE_IN_SECONDS,
  INSIGHT_SCAN_CURSOR_TTL_IN_SECONDS,
  INSIGHT_SCAN_SCHEDULE_NAMESPACE,
  InsightProjectScanLease,
  getLookKey,
  getLookPeriod,
  isLookOnEveryScan,
  isLookTick,
} from "../../../../../Server/Utils/AI/SRE/Insights/InsightScanSchedule";
import { InsightLookSchedule } from "../../../../../Server/Utils/AI/SRE/Insights/Types";
import { DATA_DRIFT_LOOK } from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/DataDriftDetector";
import { METRIC_DRIFT_LOOK } from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/MetricDriftDetector";
import InsightScanner from "../../../../../Server/Utils/AI/SRE/Insights/InsightScanner";
import GlobalCache from "../../../../../Server/Infrastructure/GlobalCache";
import ObjectID from "../../../../../Types/ObjectID";
import {
  INSIGHT_SCAN_EVERY_MINUTES,
  TELEMETRY_AI_LANE_LIST,
  TELEMETRY_AI_LANES,
  TelemetryAiLane,
} from "../../../../../Types/AI/TelemetryAi";
import InsightScanCacheFake from "./InsightScanCacheFake";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * WHEN A PROJECT'S LOOKS ARE DUE, AND WHERE THE SCAN GOT TO.
 *
 * A look that runs less often than every scan - a telemetry lane's hourly
 * one, Metric Drift's and Data Drift's daily ones - is claimed once per
 * period for each
 * project, by the project's first scan of the period: wherever the project
 * sits in a long scan, it gets its look once a period. Without Valkey the
 * clock decides, as it did before the claims: the scan's first tick of the
 * period.
 */

const HOURLY: InsightLookSchedule = { everyMinutes: 60, offsetMinutes: 0 };

function at(iso: string): Date {
  return new Date(iso);
}

describe("the clock's answer: a scan's first tick of the period", () => {
  test("an hourly look is due in the first 15 minutes of each UTC hour, every minute of a day", () => {
    for (let minute: number = 0; minute < 24 * 60; minute++) {
      const now: Date = new Date(Date.UTC(2026, 9, 24, 0, minute, 30));

      expect(isLookTick(HOURLY, now)).toBe(
        minute % 60 < INSIGHT_SCAN_EVERY_MINUTES,
      );
    }
  });

  test("every hourly lane looks on the same tick as the others", () => {
    for (const lane of TELEMETRY_AI_LANE_LIST) {
      const look: InsightLookSchedule = InsightScanner.getLaneLook(lane);

      expect(look.everyMinutes).toBe(TELEMETRY_AI_LANES[lane].scanEveryMinutes);
      expect(look.offsetMinutes).toBe(0);
    }

    expect(InsightScanner.getLaneLook(TelemetryAiLane.Profile)).toEqual(HOURLY);
    expect(getLookKey(InsightScanner.getLaneLook(TelemetryAiLane.Trace))).toBe(
      getLookKey(InsightScanner.getLaneLook(TelemetryAiLane.Log)),
    );
  });

  test("Exceptions looks on every scan, as AI Insights always looked for exceptions", () => {
    const look: InsightLookSchedule = InsightScanner.getLaneLook(
      TelemetryAiLane.Exception,
    );

    expect(isLookOnEveryScan(look)).toBe(true);

    for (let minute: number = 0; minute < 24 * 60; minute += 7) {
      expect(
        isLookTick(look, new Date(Date.UTC(2026, 9, 24, 0, minute, 30))),
      ).toBe(true);
    }
  });

  test("Data Drift's daily look is due only from 06:00 to 06:14 UTC", () => {
    for (let minute: number = 0; minute < 24 * 60; minute++) {
      const now: Date = new Date(Date.UTC(2026, 9, 24, 0, minute, 30));

      expect(isLookTick(DATA_DRIFT_LOOK, now)).toBe(
        minute >= 6 * 60 && minute < 6 * 60 + 15,
      );
    }

    expect(isLookOnEveryScan(DATA_DRIFT_LOOK)).toBe(false);
  });

  test("Metric Drift's daily look is due only from 05:00 to 05:14 UTC", () => {
    for (let minute: number = 0; minute < 24 * 60; minute++) {
      const now: Date = new Date(Date.UTC(2026, 9, 24, 0, minute, 30));

      expect(isLookTick(METRIC_DRIFT_LOOK, now)).toBe(
        minute >= 5 * 60 && minute < 5 * 60 + 15,
      );
    }

    expect(isLookTick(METRIC_DRIFT_LOOK, at("2026-12-03T05:14:59.999Z"))).toBe(
      true,
    );
    expect(isLookTick(METRIC_DRIFT_LOOK, at("2026-12-03T05:15:00.000Z"))).toBe(
      false,
    );
    expect(isLookTick(METRIC_DRIFT_LOOK, at("2026-12-03T04:59:59.999Z"))).toBe(
      false,
    );
    expect(isLookOnEveryScan(METRIC_DRIFT_LOOK)).toBe(false);
  });

  test("whatever minute and second Workers stagger the scan's cron to, each look is due on exactly one tick of its period", () => {
    for (
      let minuteOffset: number = 0;
      minuteOffset < INSIGHT_SCAN_EVERY_MINUTES;
      minuteOffset++
    ) {
      for (const secondOffset of [0, 1, 30, 59]) {
        const ticks: Array<Date> = [];

        for (
          let minuteOfDay: number = minuteOffset;
          minuteOfDay < 24 * 60;
          minuteOfDay += INSIGHT_SCAN_EVERY_MINUTES
        ) {
          ticks.push(
            new Date(Date.UTC(2026, 11, 3, 0, minuteOfDay, secondOffset)),
          );
        }

        expect(ticks).toHaveLength(96);

        for (const [look, hourInUtc] of [
          [METRIC_DRIFT_LOOK, 5],
          [DATA_DRIFT_LOOK, 6],
        ] as Array<[InsightLookSchedule, number]>) {
          const looks: Array<Date> = ticks.filter((tick: Date): boolean => {
            return isLookTick(look, tick);
          });

          expect(looks).toHaveLength(1);
          expect(looks[0]!.getUTCHours()).toBe(hourInUtc);
          expect(looks[0]!.getUTCMinutes()).toBe(minuteOffset);
        }

        for (let hour: number = 0; hour < 24; hour++) {
          expect(
            ticks.filter((tick: Date): boolean => {
              return tick.getUTCHours() === hour && isLookTick(HOURLY, tick);
            }),
          ).toHaveLength(1);
        }
      }
    }
  });
});

describe("a look's periods", () => {
  test("an hourly look's period is the UTC hour", () => {
    expect(getLookPeriod(HOURLY, at("2026-10-24T09:00:00.000Z"))).toBe(
      getLookPeriod(HOURLY, at("2026-10-24T09:59:59.999Z")),
    );
    expect(getLookPeriod(HOURLY, at("2026-10-24T10:00:00.000Z"))).toBe(
      getLookPeriod(HOURLY, at("2026-10-24T09:00:00.000Z")) + 1,
    );
  });

  test("Data Drift's period runs from 06:00 UTC to 06:00 UTC the next day", () => {
    const sixToday: number = getLookPeriod(
      DATA_DRIFT_LOOK,
      at("2026-10-24T06:00:00.000Z"),
    );

    expect(getLookPeriod(DATA_DRIFT_LOOK, at("2026-10-24T05:59:59.000Z"))).toBe(
      sixToday - 1,
    );
    expect(getLookPeriod(DATA_DRIFT_LOOK, at("2026-10-24T23:59:00.000Z"))).toBe(
      sixToday,
    );
    expect(getLookPeriod(DATA_DRIFT_LOOK, at("2026-10-25T05:59:00.000Z"))).toBe(
      sixToday,
    );
    expect(getLookPeriod(DATA_DRIFT_LOOK, at("2026-10-25T06:00:00.000Z"))).toBe(
      sixToday + 1,
    );
  });

  test("looks with the same schedule share one key, others do not", () => {
    expect(getLookKey({ everyMinutes: 60, offsetMinutes: 0 })).toBe(
      getLookKey(HOURLY),
    );
    expect(getLookKey(DATA_DRIFT_LOOK)).not.toBe(getLookKey(HOURLY));
  });
});

describe("claiming a look on a project's first scan of its period", () => {
  let nowMs: number = 0;
  let cache: InsightScanCacheFake;

  beforeEach(() => {
    nowMs = Date.parse("2026-10-24T09:00:00.000Z");
    cache = new InsightScanCacheFake(() => {
      return nowMs;
    });
    cache.install();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  async function claim(
    projectId: ObjectID,
    look: InsightLookSchedule,
    iso: string,
  ): Promise<boolean> {
    nowMs = Date.parse(iso);

    return await InsightScanSchedule.claimLook({
      projectId: projectId,
      look: look,
      at: new Date(iso),
      fallbackAt: new Date(iso),
    });
  }

  test("the first scan of the hour has it, whatever the minute - and no later scan that hour", async () => {
    const projectId: ObjectID = ObjectID.generate();

    // Reached late in the hour by a long scan: it still gets its hourly look.
    await expect(
      claim(projectId, HOURLY, "2026-10-24T09:47:00.000Z"),
    ).resolves.toBe(true);
    await expect(
      claim(projectId, HOURLY, "2026-10-24T09:52:00.000Z"),
    ).resolves.toBe(false);
    await expect(
      claim(projectId, HOURLY, "2026-10-24T09:59:59.000Z"),
    ).resolves.toBe(false);

    // The next hour is a period of its own.
    await expect(
      claim(projectId, HOURLY, "2026-10-24T10:03:00.000Z"),
    ).resolves.toBe(true);
    await expect(
      claim(projectId, HOURLY, "2026-10-24T10:18:00.000Z"),
    ).resolves.toBe(false);
  });

  test("each project claims its own look", async () => {
    const first: ObjectID = ObjectID.generate();
    const second: ObjectID = ObjectID.generate();

    await expect(
      claim(first, HOURLY, "2026-10-24T09:05:00.000Z"),
    ).resolves.toBe(true);
    await expect(
      claim(second, HOURLY, "2026-10-24T09:06:00.000Z"),
    ).resolves.toBe(true);
    await expect(
      claim(first, HOURLY, "2026-10-24T09:20:00.000Z"),
    ).resolves.toBe(false);
  });

  test("Data Drift is read once a day, on the first scan from 06:00 UTC", async () => {
    const projectId: ObjectID = ObjectID.generate();

    // Yesterday's period, claimed then: nothing before 06:00 today.
    await expect(
      claim(projectId, DATA_DRIFT_LOOK, "2026-10-24T05:50:00.000Z"),
    ).resolves.toBe(true);
    await expect(
      claim(projectId, DATA_DRIFT_LOOK, "2026-10-24T05:58:00.000Z"),
    ).resolves.toBe(false);

    await expect(
      claim(projectId, DATA_DRIFT_LOOK, "2026-10-24T06:31:00.000Z"),
    ).resolves.toBe(true);
    await expect(
      claim(projectId, DATA_DRIFT_LOOK, "2026-10-24T18:00:00.000Z"),
    ).resolves.toBe(false);
    await expect(
      claim(projectId, DATA_DRIFT_LOOK, "2026-10-25T05:59:00.000Z"),
    ).resolves.toBe(false);
    await expect(
      claim(projectId, DATA_DRIFT_LOOK, "2026-10-25T06:02:00.000Z"),
    ).resolves.toBe(true);
  });

  test("a look on every scan is never claimed, and always due", async () => {
    const projectId: ObjectID = ObjectID.generate();
    const everyScan: InsightLookSchedule = InsightScanner.getLaneLook(
      TelemetryAiLane.Exception,
    );

    for (const iso of [
      "2026-10-24T09:05:00.000Z",
      "2026-10-24T09:20:00.000Z",
      "2026-10-24T09:35:00.000Z",
    ]) {
      await expect(claim(projectId, everyScan, iso)).resolves.toBe(true);
    }

    expect(GlobalCache.setStringIfNotExists).not.toHaveBeenCalled();
  });

  test("the claim outlives its period's last scan, and lapses after", async () => {
    const projectId: ObjectID = ObjectID.generate();

    await claim(projectId, HOURLY, "2026-10-24T09:00:00.000Z");

    expect(GlobalCache.setStringIfNotExists).toHaveBeenCalledWith(
      INSIGHT_SCAN_SCHEDULE_NAMESPACE,
      expect.stringContaining(projectId.toString()),
      "1",
      { expiresInSeconds: 2 * 60 * 60 },
    );
  });

  test("without Valkey the clock decides, at the start of the scan's run", async () => {
    const projectId: ObjectID = ObjectID.generate();
    cache.isDown = true;

    // The run started in the hour's first 15 minutes: every project it reaches looks.
    await expect(
      InsightScanSchedule.claimLook({
        projectId: projectId,
        look: HOURLY,
        at: at("2026-10-24T09:40:00.000Z"),
        fallbackAt: at("2026-10-24T09:05:59.000Z"),
      }),
    ).resolves.toBe(true);

    // A run that started later in the hour: none does.
    await expect(
      InsightScanSchedule.claimLook({
        projectId: projectId,
        look: HOURLY,
        at: at("2026-10-24T09:40:00.000Z"),
        fallbackAt: at("2026-10-24T09:20:59.000Z"),
      }),
    ).resolves.toBe(false);
  });
});

describe("the project scan lease", () => {
  let nowMs: number = 0;
  let cache: InsightScanCacheFake;

  beforeEach(() => {
    nowMs = Date.parse("2026-10-24T09:00:00.000Z");
    cache = new InsightScanCacheFake(() => {
      return nowMs;
    });
    cache.install();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a project held by one scan is not taken by another until it is given back", async () => {
    const projectId: ObjectID = ObjectID.generate();

    const first: InsightProjectScanLease =
      await InsightScanSchedule.takeProjectScan(projectId);
    const second: InsightProjectScanLease =
      await InsightScanSchedule.takeProjectScan(projectId);

    expect(first.isTaken).toBe(true);
    expect(second.isTaken).toBe(false);

    // A lease that was not taken gives nothing back.
    await second.release();
    expect((await InsightScanSchedule.takeProjectScan(projectId)).isTaken).toBe(
      false,
    );

    await first.release();
    expect((await InsightScanSchedule.takeProjectScan(projectId)).isTaken).toBe(
      true,
    );
  });

  test("other projects are not held by it", async () => {
    await InsightScanSchedule.takeProjectScan(ObjectID.generate());

    expect(
      (await InsightScanSchedule.takeProjectScan(ObjectID.generate())).isTaken,
    ).toBe(true);
  });

  test("a scan that ran past its lease does not give back the next scan's", async () => {
    const projectId: ObjectID = ObjectID.generate();

    const late: InsightProjectScanLease =
      await InsightScanSchedule.takeProjectScan(projectId);

    nowMs += (INSIGHT_PROJECT_SCAN_LEASE_IN_SECONDS + 1) * 1000;

    const next: InsightProjectScanLease =
      await InsightScanSchedule.takeProjectScan(projectId);
    expect(next.isTaken).toBe(true);

    await late.release();

    expect((await InsightScanSchedule.takeProjectScan(projectId)).isTaken).toBe(
      false,
    );

    await next.release();
    expect((await InsightScanSchedule.takeProjectScan(projectId)).isTaken).toBe(
      true,
    );
  });

  test("a worker that dies mid-scan leaves the project to a later scan once the lease lapses", async () => {
    const projectId: ObjectID = ObjectID.generate();

    await InsightScanSchedule.takeProjectScan(projectId);

    nowMs += (INSIGHT_PROJECT_SCAN_LEASE_IN_SECONDS - 1) * 1000;
    expect((await InsightScanSchedule.takeProjectScan(projectId)).isTaken).toBe(
      false,
    );

    nowMs += 2 * 1000;
    expect((await InsightScanSchedule.takeProjectScan(projectId)).isTaken).toBe(
      true,
    );
  });

  test("without Valkey the scan goes on without a lease, and giving it back never throws", async () => {
    cache.isDown = true;

    const lease: InsightProjectScanLease =
      await InsightScanSchedule.takeProjectScan(ObjectID.generate());

    expect(lease.isTaken).toBe(true);
    await expect(lease.release()).resolves.toBeUndefined();
  });

  test("giving a lease back when Valkey went away meanwhile never throws", async () => {
    const lease: InsightProjectScanLease =
      await InsightScanSchedule.takeProjectScan(ObjectID.generate());

    cache.isDown = true;

    await expect(lease.release()).resolves.toBeUndefined();
  });
});

describe("the cursor: where the last run stopped", () => {
  let nowMs: number = 0;
  let cache: InsightScanCacheFake;

  beforeEach(() => {
    nowMs = Date.parse("2026-10-24T09:00:00.000Z");
    cache = new InsightScanCacheFake(() => {
      return nowMs;
    });
    cache.install();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a run that stopped is carried on from; one that went round starts the next from the top", async () => {
    const lastStarted: ObjectID = ObjectID.generate();

    await expect(InsightScanSchedule.readCursor()).resolves.toBeNull();

    await InsightScanSchedule.saveCursor(lastStarted);
    expect((await InsightScanSchedule.readCursor())?.toString()).toBe(
      lastStarted.toString(),
    );

    await InsightScanSchedule.saveCursor(null);
    await expect(InsightScanSchedule.readCursor()).resolves.toBeNull();
  });

  test("a scan that stopped for a day starts again from the top", async () => {
    await InsightScanSchedule.saveCursor(ObjectID.generate());

    nowMs += 24 * 60 * 60 * 1000 + 1000;

    await expect(InsightScanSchedule.readCursor()).resolves.toBeNull();
  });

  test("a cursor that is not a project id is read as the top", async () => {
    await GlobalCache.setString(
      INSIGHT_SCAN_SCHEDULE_NAMESPACE,
      "cursor",
      "not-an-id",
      { expiresInSeconds: INSIGHT_SCAN_CURSOR_TTL_IN_SECONDS },
    );

    await expect(InsightScanSchedule.readCursor()).resolves.toBeNull();
  });

  test("without Valkey: from the top, and saving never throws", async () => {
    cache.isDown = true;

    await expect(InsightScanSchedule.readCursor()).resolves.toBeNull();
    await expect(
      InsightScanSchedule.saveCursor(ObjectID.generate()),
    ).resolves.toBeUndefined();
    await expect(InsightScanSchedule.saveCursor(null)).resolves.toBeUndefined();
  });
});
