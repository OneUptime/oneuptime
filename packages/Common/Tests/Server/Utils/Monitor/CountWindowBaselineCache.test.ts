import AnalyticsBaseModel from "../../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import LogCountBaseline from "../../../../Models/AnalyticsModels/LogCountBaseline";
import SpanCountBaseline from "../../../../Models/AnalyticsModels/SpanCountBaseline";
import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import { MetricBaselineService } from "../../../../Server/Services/MetricBaselineService";
import {
  getQuerySettings,
  INTERACTIVE_READ_TIME_LIMIT,
} from "../../../../Server/Utils/AnalyticsDatabase/QuerySettingsHelper";
import CountWindowBaseline, {
  COUNT_BASELINE_CACHE_NAMESPACE,
  COUNT_BASELINE_CACHE_SECONDS,
  COUNT_BASELINE_SETTLED_DAYS,
  CountBaselinePlan,
} from "../../../../Server/Utils/Monitor/CountWindowBaseline";
import { CountBaselineSummary } from "../../../../Server/Utils/Monitor/Criteria/CountAnomaly";
import MetricHourBaseline from "../../../../Server/Utils/Monitor/MetricHourBaseline";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject } from "../../../../Types/JSON";
import { SeededRandom, seededRandom } from "../../../Helpers/SeededRandom";
import crypto from "crypto";

/*
 * A Logs or Traces monitor is checked every minute, and its baseline reads
 * earlier weeks that do not change in the hour (#12275). What a statement
 * read is kept for the hour and folded again by each check, so a check that
 * finds it judges as a read of its own would. These checks run every minute
 * against a rollup kept here in memory, once with the cache and once
 * without, and compare every answer.
 *
 * That the statements do what they say against the real rollups, cached
 * and not, is in MonitorCountBaselineClickhouse.test.ts (packages/App).
 */

const MINUTE: number = 60 * 1000;
const HOUR: number = 60 * MINUTE;
const DAY: number = 24 * HOUR;

// A Monday morning; the checks below run from here.
const START: number = Date.UTC(2026, 10, 2, 9, 17, 23);

const TABLE: string = "LogCountBaseline";
const SCOPE: string =
  "projectId = 'project-a' AND primaryEntityId IN ('checkout')";
const COUNT: string = "countMerge(logCountState)";

function dayOf(time: number): string {
  return new Date(time).toISOString().substring(0, 10);
}

interface Cell {
  minute: number;
  day: string;
  storedHour: number;
  count: number;
}

/*
 * The rollup as the two statements read it: what a scope sent in each
 * minute, answered as ClickHouse answers them, UInt64 as text. A minute with
 * a count of 0 is one the scope sent only what the monitor does not count.
 */
class FakeRollup {
  public readonly reads: Array<string> = [];
  private cells: Array<Cell> = [];

  public add(time: number, count: number): void {
    const minute: number = Math.floor(time / MINUTE);

    this.cells.push({
      minute,
      day: dayOf(minute * MINUTE),
      storedHour: MetricHourBaseline.toStoredHour(
        MetricBaselineService.computeHourOfWeek(new Date(minute * MINUTE)),
      ),
      count,
    });
  }

  // What the rollup's TTL does: the days before `day` are gone.
  public dropBefore(day: string): void {
    this.cells = this.cells.filter((cell: Cell): boolean => {
      return cell.day >= day;
    });
  }

  public readonly query: (sql: string) => Promise<Array<JSONObject>> = async (
    sql: string,
  ): Promise<Array<JSONObject>> => {
    this.reads.push(sql);

    return this.answer(sql);
  };

  public windowReads(): Array<string> {
    return this.reads.filter((sql: string): boolean => {
      return sql.includes("AS windowIndex");
    });
  }

  public firstHeardReads(): Array<string> {
    return this.reads.filter((sql: string): boolean => {
      return sql.includes("AS firstDay");
    });
  }

  public answer(sql: string): Array<JSONObject> {
    return sql.includes("AS windowIndex")
      ? this.getWindows(sql)
      : this.getFirstHeard(sql);
  }

  private getWindows(sql: string): Array<JSONObject> {
    const windowMinutes: number = Number(
      match(sql, /minuteOfHour,\s+(\d+)\s+\) AS windowIndex/),
    );
    const storedHours: Set<number> = new Set<number>(
      match(sql, /hourOfWeek IN \(([\d, ]+)\)/)
        .split(",")
        .map((hour: string): number => {
          return Number(hour);
        }),
    );
    const firstDay: string = match(sql, /AND day >= toDate\('([\d-]+)'\)/);
    const lastDay: string = match(sql, /AND day <= toDate\('([\d-]+)'\)/);
    const windows: Map<number, number> = new Map<number, number>();

    for (const cell of this.cells) {
      if (
        cell.day < firstDay ||
        cell.day > lastDay ||
        !storedHours.has(cell.storedHour)
      ) {
        continue;
      }

      const index: number = Math.floor(cell.minute / windowMinutes);

      windows.set(index, (windows.get(index) || 0) + cell.count);
    }

    return Array.from(windows.entries()).map(
      ([index, count]: [number, number]): JSONObject => {
        return { windowIndex: String(index), c: String(count) };
      },
    );
  }

  private getFirstHeard(sql: string): Array<JSONObject> {
    const settledSince: string = match(
      sql,
      /countIf\(day >= toDate\('([\d-]+)'\)\)/,
    );
    const lastDay: string = match(sql, /AND day <= toDate\('([\d-]+)'\)/);
    const days: Array<string> = this.cells
      .map((cell: Cell): string => {
        return cell.day;
      })
      .filter((day: string): boolean => {
        return day <= lastDay;
      })
      .sort();
    const settled: Array<string> = days.filter((day: string): boolean => {
      return day >= settledSince;
    });

    // An aggregate of no rows is one row of defaults.
    return [
      {
        c: String(days.length),
        firstDay: days[0] || "1970-01-01",
        settledCount: String(settled.length),
        firstSettledDay: settled[0] || "1970-01-01",
      },
    ];
  }
}

function match(sql: string, pattern: RegExp): string {
  const found: RegExpExecArray | null = pattern.exec(sql);

  if (!found) {
    throw new Error(`${pattern.source} is not in ${sql}`);
  }

  return found[1]!;
}

interface CacheWrite {
  namespace: string;
  key: string;
  value: JSONObject;
  expiresInSeconds: number | undefined;
}

/*
 * Redis under GlobalCache: text that expires, by the clock the checks run
 * on. GlobalCache's own JSON is kept, so what a check finds is what Redis
 * would give back. Off, it fails as GlobalCache does without Redis.
 */
class FakeCache {
  public enabled: boolean = true;
  public now: number = START;
  public readonly writes: Array<CacheWrite> = [];
  public readonly entries: Map<string, { value: string; expiresAt: number }> =
    new Map<string, { value: string; expiresAt: number }>();

  public install(): void {
    jest.spyOn(GlobalCache, "getString").mockImplementation((async (
      namespace: string,
      key: string,
    ): Promise<string | null> => {
      if (!this.enabled) {
        throw new Error("Cache is not connected");
      }

      const entry: { value: string; expiresAt: number } | undefined =
        this.entries.get(`${namespace}-${key}`);

      return entry && entry.expiresAt > this.now ? entry.value : null;
    }) as never);

    jest.spyOn(GlobalCache, "setString").mockImplementation((async (
      namespace: string,
      key: string,
      value: string,
      options: { expiresInSeconds: number },
    ): Promise<void> => {
      if (!this.enabled) {
        throw new Error("Cache is not connected");
      }

      this.entries.set(`${namespace}-${key}`, {
        value,
        expiresAt: this.now + options.expiresInSeconds * 1000,
      });
      this.writes.push({
        namespace,
        key,
        value: JSON.parse(value) as JSONObject,
        expiresInSeconds: options.expiresInSeconds,
      });
    }) as never);
  }
}

interface Check {
  windowSeconds: number;
  // The window judged ends at the check's time unless this says otherwise.
  windowEnd?: number | undefined;
  windowDays?: number | undefined;
  minSamples?: number | undefined;
  scopeClause?: string | undefined;
  countExpression?: string | undefined;
}

describe("CountWindowBaseline.read, kept for the hour", () => {
  let rollup: FakeRollup;
  let cache: FakeCache;

  beforeEach(() => {
    rollup = new FakeRollup();
    cache = new FakeCache();
    cache.install();

    jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
      return new Date(cache.now);
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  // A check at `now`, of the window that ends then, through the cache.
  function read(
    check: Check,
    query: (sql: string) => Promise<Array<JSONObject>> = rollup.query,
  ): Promise<CountBaselineSummary | null> {
    return CountWindowBaseline.read({
      tableName: TABLE,
      countExpression: check.countExpression || COUNT,
      scopeClause: check.scopeClause || SCOPE,
      windowEnd: new Date(check.windowEnd ?? cache.now),
      windowSeconds: check.windowSeconds,
      windowDays: check.windowDays,
      minSamples: check.minSamples,
      query,
    });
  }

  // The same check as a read of its own: no cache, and not counted.
  async function readFresh(check: Check): Promise<CountBaselineSummary | null> {
    cache.enabled = false;

    try {
      return await read(check, async (sql: string) => {
        return rollup.answer(sql);
      });
    } finally {
      cache.enabled = true;
    }
  }

  /*
   * A check every minute from START for `minutes`, each judged with the
   * cache and without it. `during` runs before each, as time passes.
   */
  async function checkEveryMinute(
    check: Check,
    minutes: number,
    during?: (minute: number) => void,
  ): Promise<Array<CountBaselineSummary | null>> {
    const answers: Array<CountBaselineSummary | null> = [];

    for (let minute: number = 0; minute < minutes; minute++) {
      cache.now = START + minute * MINUTE;
      during?.(minute);

      const kept: CountBaselineSummary | null = await read(check);

      expect(kept).toEqual(await readFresh(check));
      answers.push(kept);
    }

    return answers;
  }

  // The statements the checks asked, each once.
  function statementsOf(reads: Array<string>): Set<string> {
    return new Set<string>(reads);
  }

  // A busy scope: something every minute of the three weeks before START.
  function fillBusy(seed: number): void {
    const random: SeededRandom = seededRandom(seed);

    for (
      let time: number = START - 22 * DAY;
      time < START + 3 * HOUR;
      time += MINUTE
    ) {
      const hourOfDay: number = new Date(time).getUTCHours();

      rollup.add(
        time,
        Math.round(20 + 10 * Math.sin(hourOfDay / 4)) + random(15),
      );
    }
  }

  /*
   * A statement names the hours of the week it reads, which move on with
   * the windows: once an hour, and for a window of a day, whose samples are
   * whole days, once a day. 130 checks from 09:17 read at most once in each
   * of the three hours they run in.
   */
  test.each([
    ["a minute", 60, 3],
    ["5 minutes", 300, 3],
    ["15 minutes", 900, 3],
    ["an hour", 3600, 3],
    ["a day", 86400, 1],
  ])(
    "a window of %s checked every minute for two hours judges as reads of its own would, from one read of the windows an hour",
    async (_: string, windowSeconds: number, statements: number) => {
      fillBusy(windowSeconds);

      const answers: Array<CountBaselineSummary | null> =
        await checkEveryMinute({ windowSeconds }, 130);

      // A real baseline every minute, which moves as the windows do.
      expect(
        answers.every((answer: CountBaselineSummary | null): boolean => {
          return Boolean(answer?.isReliable);
        }),
      ).toBe(true);

      if (statements > 1) {
        expect(
          new Set<string>(
            answers.map((answer: CountBaselineSummary | null): string => {
              return JSON.stringify(answer);
            }),
          ).size,
        ).toBeGreaterThan(1);
      }

      const reads: Array<string> = rollup.windowReads();

      // 130 checks, and three reads: one an hour, of what they asked then.
      expect(reads).toHaveLength(3);
      expect(statementsOf(reads).size).toBe(statements);
      // A busy scope's oldest week has rows, so it asks nothing more.
      expect(rollup.firstHeardReads()).toHaveLength(0);
    },
  );

  test("what is ingested now changes neither answer", async () => {
    fillBusy(7);

    await checkEveryMinute({ windowSeconds: 300 }, 70, (minute: number) => {
      rollup.add(cache.now - 30 * 1000, 500 + minute);
    });

    expect(rollup.windowReads().length).toBeLessThanOrEqual(2);
  });

  /*
   * A search's time limit, and not the interactive tier's caps on how much
   * it may read: a large scope's baseline would be refused at every check
   * (CountWindowBaseline.getReadSettings).
   */
  test("both statements stop at a search's time limit, are not capped by size, and are kept under the statement without them", async () => {
    rollup.add(START - 40 * DAY, 3);

    await read({ windowSeconds: 900 });

    const settings: string = getQuerySettings({
      ...INTERACTIVE_READ_TIME_LIMIT,
    });

    expect(CountWindowBaseline.getReadSettings()).toBe(settings);
    expect(rollup.reads).toHaveLength(2);

    for (const sql of rollup.reads) {
      expect(sql.endsWith(settings)).toBe(true);
      expect(sql).toContain("max_execution_time = 45");
      expect(sql).toContain("timeout_overflow_mode = 'throw'");
      expect(sql).not.toContain("max_bytes_to_read");
      expect(sql).not.toContain("max_rows_to_read");
    }

    expect(cache.writes).toHaveLength(2);

    cache.writes.forEach((write: CacheWrite, index: number) => {
      const statement: string = rollup.reads[index]!.slice(0, -settings.length);

      expect(write.namespace).toBe(COUNT_BASELINE_CACHE_NAMESPACE);
      expect(write.expiresInSeconds).toBe(COUNT_BASELINE_CACHE_SECONDS);
      expect(COUNT_BASELINE_CACHE_SECONDS).toBe(60 * 60);
      expect(write.key).toBe(
        `${TABLE}:${crypto.createHash("sha256").update(statement).digest("hex")}`,
      );
      expect(write.value).toEqual({
        rows: rollup.answer(rollup.reads[index]!),
      });
    });
  });

  test("what is kept is the rows, so monitors that ask the same of a scope share them and judge by their own settings", async () => {
    fillBusy(11);

    const strict: CountBaselineSummary | null = await read({
      windowSeconds: 60,
      minSamples: 100000,
    });
    const usual: CountBaselineSummary | null = await read({
      windowSeconds: 60,
    });

    expect(rollup.windowReads()).toHaveLength(1);
    expect(strict?.isReliable).toBe(false);
    expect(usual?.isReliable).toBe(true);
    expect(usual).toEqual(await readFresh({ windowSeconds: 60 }));
  });

  test("another scope, count, window or baseline window is another read", async () => {
    fillBusy(13);

    await read({ windowSeconds: 60 });
    await read({
      windowSeconds: 60,
      scopeClause: "projectId = 'project-a' AND primaryEntityId IN ('cart')",
    });
    await read({
      windowSeconds: 60,
      countExpression: "countMergeIf(logCountState, severityText IN ('Error'))",
    });
    await read({ windowSeconds: 300 });
    await read({ windowSeconds: 60, windowDays: 21 });
    await read({ windowSeconds: 60 });

    expect(rollup.windowReads()).toHaveLength(5);
    expect(statementsOf(rollup.windowReads()).size).toBe(5);
  });

  test("a read is kept for the hour, and read again after it", async () => {
    fillBusy(17);

    await read({ windowSeconds: 60, windowEnd: START });

    // The same window, asked again a minute short of the hour.
    cache.now = START + HOUR - MINUTE;
    await read({ windowSeconds: 60, windowEnd: START });

    expect(rollup.windowReads()).toHaveLength(1);

    cache.now = START + HOUR + MINUTE;
    await read({ windowSeconds: 60, windowEnd: START });

    expect(rollup.windowReads()).toHaveLength(2);
    expect(statementsOf(rollup.windowReads()).size).toBe(1);
  });

  test("a quiet scope's first-heard read is kept, as its windows are", async () => {
    rollup.add(START - 40 * DAY, 3);

    const answers: Array<CountBaselineSummary | null> = await checkEveryMinute(
      { windowSeconds: 900 },
      130,
    );

    expect(answers[0]).toMatchObject({ mean: 0, isReliable: true });
    expect(rollup.windowReads()).toHaveLength(3);
    // One statement all along, read once an hour.
    expect(rollup.firstHeardReads()).toHaveLength(3);
    expect(statementsOf(rollup.firstHeardReads()).size).toBe(1);
  });

  test("a scope never heard from is kept as never heard from", async () => {
    const answers: Array<CountBaselineSummary | null> = await checkEveryMinute(
      { windowSeconds: 900 },
      50,
    );

    expect(
      answers.every((answer: CountBaselineSummary | null) => {
        return answer === null;
      }),
    ).toBe(true);
    expect(rollup.firstHeardReads()).toHaveLength(1);
  });

  test("a scope heard from only on days the rollup may drop within the hour is asked again each check, and its answer goes when they do", async () => {
    rollup.add(START - (COUNT_BASELINE_SETTLED_DAYS + 1.5) * DAY, 3);

    const answers: Array<CountBaselineSummary | null> = await checkEveryMinute(
      { windowSeconds: 900 },
      40,
      (minute: number) => {
        if (minute === 20) {
          rollup.dropBefore(dayOf(START - COUNT_BASELINE_SETTLED_DAYS * DAY));
        }
      },
    );

    expect(answers[19]).toMatchObject({ mean: 0, isReliable: true });
    expect(answers[20]).toBeNull();
    // Every check until they went; then nothing heard, which is kept.
    expect(rollup.firstHeardReads()).toHaveLength(21);
  });

  test("a scope heard from long ago and since is kept: a drop cannot change the weeks it was heard from in", async () => {
    rollup.add(START - 100 * DAY, 3);
    rollup.add(START - 30 * DAY, 3);

    const answers: Array<CountBaselineSummary | null> = await checkEveryMinute(
      { windowSeconds: 900 },
      40,
      (minute: number) => {
        if (minute === 20) {
          rollup.dropBefore(dayOf(START - 90 * DAY));
        }
      },
    );

    expect(answers[39]).toEqual(answers[0]);
    expect(answers[0]).toMatchObject({ mean: 0, isReliable: true });
    expect(rollup.firstHeardReads()).toHaveLength(1);
  });

  test("a scope whose oldest days may go, and that was quiet until a week read, is asked again each check", async () => {
    rollup.add(START - 100 * DAY, 3);
    rollup.add(START - 10 * DAY, 3);

    const answers: Array<CountBaselineSummary | null> = await checkEveryMinute(
      { windowSeconds: 900 },
      40,
      (minute: number) => {
        if (minute === 20) {
          rollup.dropBefore(dayOf(START - 90 * DAY));
        }
      },
    );

    // Two weeks of quiet, then one: the week before it began is not silence.
    expect(answers[19]).toMatchObject({ mean: 0, isReliable: true });
    expect(answers[20]).toMatchObject({ mean: 0, isReliable: false });
    // Every check until they went; then its first day stays, and is kept.
    expect(rollup.firstHeardReads()).toHaveLength(21);
  });

  test.each([
    ["LogCountBaseline", new LogCountBaseline()],
    ["SpanCountBaseline", new SpanCountBaseline()],
  ])(
    "the days a read may reach and be kept stop two short of what %s keeps",
    (_: string, model: AnalyticsBaseModel) => {
      expect(model.ttlExpression).toBe("day + INTERVAL 90 DAY");
      expect(COUNT_BASELINE_SETTLED_DAYS).toBe(90 - 2);
      expect(MetricBaselineService.MAX_WINDOW_DAYS).toBe(90);
    },
  );

  test("a read of days the rollup may drop within the hour is not kept, and one of days it keeps is", async () => {
    fillBusy(19);

    const plan: CountBaselinePlan = CountWindowBaseline.getPlan({
      windowEnd: new Date(START),
      windowSeconds: 3 * 86400,
      windowDays: 90,
    });

    expect(
      plan.firstDay < dayOf(START - COUNT_BASELINE_SETTLED_DAYS * DAY),
    ).toBe(true);

    await checkEveryMinute({ windowSeconds: 3 * 86400, windowDays: 90 }, 5);

    expect(rollup.windowReads()).toHaveLength(5);

    // Ninety days of a minute's window reach back 84 days and a half hour.
    await checkEveryMinute({ windowSeconds: 60, windowDays: 90 }, 5);

    expect(rollup.windowReads()).toHaveLength(6);
  });

  test("without a cache every check still reads and judges", async () => {
    fillBusy(23);
    cache.enabled = false;

    const answers: Array<CountBaselineSummary | null> = [];

    for (let minute: number = 0; minute < 10; minute++) {
      cache.now = START + minute * MINUTE;
      answers.push(await read({ windowSeconds: 60 }));
    }

    cache.enabled = true;

    expect(rollup.windowReads()).toHaveLength(10);

    for (let minute: number = 0; minute < 10; minute++) {
      cache.now = START + minute * MINUTE;
      expect(answers[minute]).toEqual(await readFresh({ windowSeconds: 60 }));
    }
  });

  test("a read that fails is not kept, and the next check reads again", async () => {
    fillBusy(29);

    await expect(
      read({ windowSeconds: 60 }, async () => {
        throw new Error("Code: 159. TIMEOUT_EXCEEDED");
      }),
    ).rejects.toThrow("TIMEOUT_EXCEEDED");

    expect(cache.writes).toHaveLength(0);

    expect(await read({ windowSeconds: 60 })).toEqual(
      await readFresh({ windowSeconds: 60 }),
    );
    expect(rollup.windowReads()).toHaveLength(1);
  });

  test("what the cache holds that is not rows is read again", async () => {
    fillBusy(31);

    await read({ windowSeconds: 60 });

    for (const [key, entry] of cache.entries) {
      cache.entries.set(key, { ...entry, value: JSON.stringify({ rows: 3 }) });
    }

    expect(await read({ windowSeconds: 60 })).toEqual(
      await readFresh({ windowSeconds: 60 }),
    );
    expect(rollup.windowReads()).toHaveLength(2);
  });
});
