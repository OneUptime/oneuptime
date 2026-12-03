import TelemetryUsageIngestTracker, {
  TRACKER_EXCLUDED_METRIC_NAMES,
} from "../../../../Server/Utils/TelemetryUsage/TelemetryUsageIngestTracker";
import Redis from "../../../../Server/Infrastructure/Redis";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import { JSONObject } from "../../../../Types/JSON";
import {
  EXCEPTION_SOURCE_ATTRIBUTE,
  ExceptionSource,
} from "../../../../Types/Telemetry/ExceptionSource";
import { SeededRandom, seededRandom } from "../../../Helpers/SeededRandom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * USAGE METERING SIZES EACH STORED ROW ONCE, AND FILES IT WHERE THE ROW
 * BEFORE IT WENT (#12287).
 *
 * Every row a batch stores is handed to TelemetryUsageIngestTracker once
 * the batch is written, to count the rows and the estimated bytes of each
 * service per day. It sized every string a character at a time in
 * JavaScript, and built a five-part key - after a regular expression read
 * the row's day - for every row, though a batch's rows come a resource at
 * a time: one project, one service, nearly always one day.
 *
 * Now a string is sized by Buffer.byteLength, and a row whose project,
 * entity, type, bucket and day are the row before it's goes where that row
 * went, with no key built or looked up and no pattern run over its
 * timestamp. What is counted is what was counted before, row for row and
 * byte for byte: each test holds the tracker to a copy of the tracker as it
 * was (the reference below).
 */

const NOW: Date = new Date("2026-10-22T12:00:00.000Z");

// THE TRACKER AS IT WAS BEFORE #12287, to hold the new one to.
const REFERENCE_MIN_ROW_BYTES: number = 64;
const REFERENCE_DAY: RegExp = /^(\d{4}-\d{2}-\d{2})/;

function referenceValueBytes(value: unknown, depth: number): number {
  if (value === null || value === undefined || depth > 4) {
    return 1;
  }

  if (typeof value === "string") {
    let isAscii: boolean = true;
    for (let i: number = 0; i < value.length; i++) {
      if (value.charCodeAt(i) > 0x7f) {
        isAscii = false;
        break;
      }
    }
    return (isAscii ? value.length : Buffer.byteLength(value, "utf8")) + 1;
  }

  if (typeof value === "number" || typeof value === "bigint") {
    return 8;
  }

  if (typeof value === "boolean") {
    return 1;
  }

  if (value instanceof Date) {
    return 8;
  }

  if (Array.isArray(value)) {
    let total: number = 8;
    for (let i: number = 0; i < value.length; i++) {
      total += referenceValueBytes(value[i], depth + 1);
    }
    return total;
  }

  if (typeof value === "object") {
    let total: number = 8;
    const record: Record<string, unknown> = value as Record<string, unknown>;
    for (const key of Object.keys(record)) {
      total += key.length + 1;
      total += referenceValueBytes(record[key], depth + 1);
    }
    return total;
  }

  return 8;
}

function referenceRowBytes(row: JSONObject): number {
  let total: number = 0;
  for (const key of Object.keys(row)) {
    total += referenceValueBytes(row[key], 0);
  }
  return Math.max(REFERENCE_MIN_ROW_BYTES, total);
}

function referenceDay(row: JSONObject, timestampColumn: string): string {
  const raw: unknown = row[timestampColumn];
  if (typeof raw === "string") {
    const match: RegExpMatchArray | null = raw.match(REFERENCE_DAY);
    if (match && match[1]) {
      return match[1];
    }
  } else if (raw instanceof Date && !Number.isNaN(raw.getTime())) {
    return raw.toISOString().slice(0, 10);
  }

  return NOW.toISOString().slice(0, 10);
}

function referenceBucket(tableName: string, row: JSONObject): string {
  if (tableName === AnalyticsTableName.ExceptionInstance) {
    const attributes: unknown = row["attributes"];
    const source: unknown =
      attributes && typeof attributes === "object" && !Array.isArray(attributes)
        ? (attributes as Record<string, unknown>)[EXCEPTION_SOURCE_ATTRIBUTE]
        : undefined;
    return source === ExceptionSource.Log
      ? `${AnalyticsTableName.ExceptionInstance}:log`
      : `${AnalyticsTableName.ExceptionInstance}:span`;
  }

  return tableName;
}

// What the reference flushes: "hash key field" -> the increment, summed.
function referenceFlush(data: {
  tableName: string;
  rows: Array<JSONObject>;
  timestampColumn: string;
}): Map<string, number> {
  const deltas: Map<
    string,
    {
      hashKey: string;
      field: string;
      rows: number;
      bytes: number;
    }
  > = new Map();

  for (const row of data.rows) {
    if (!row) {
      continue;
    }

    const projectId: string =
      typeof row["projectId"] === "string" ? row["projectId"].trim() : "";
    const primaryEntityId: string =
      typeof row["primaryEntityId"] === "string"
        ? row["primaryEntityId"].trim()
        : "";

    if (!projectId || !primaryEntityId) {
      continue;
    }

    if (data.tableName === AnalyticsTableName.Metric) {
      const metricName: string =
        typeof row["name"] === "string" ? row["name"] : "";
      if (metricName && TRACKER_EXCLUDED_METRIC_NAMES.has(metricName)) {
        continue;
      }
    }

    const bucket: string = referenceBucket(data.tableName, row);
    const rawType: unknown = row["primaryEntityType"];
    const primaryEntityType: string =
      typeof rawType === "string" && rawType.trim() ? rawType.trim() : "";
    const utcDay: string = referenceDay(row, data.timestampColumn);
    const key: string = `${bucket}|${projectId}|${utcDay}|${primaryEntityId}|${primaryEntityType}`;

    const delta: {
      hashKey: string;
      field: string;
      rows: number;
      bytes: number;
    } = deltas.get(key) || {
      hashKey: TelemetryUsageIngestTracker.buildHashKey({
        bucket,
        projectId,
        utcDay,
      }),
      field: `${primaryEntityId}|${primaryEntityType}`,
      rows: 0,
      bytes: 0,
    };
    delta.rows += 1;
    delta.bytes += referenceRowBytes(row);
    deltas.set(key, delta);
  }

  const flushed: Map<string, number> = new Map();

  for (const delta of deltas.values()) {
    for (const [kind, value] of [
      ["rows", delta.rows],
      ["bytes", delta.bytes],
    ] as const) {
      const at: string = `${delta.hashKey} ${delta.field}|${kind}`;
      flushed.set(at, (flushed.get(at) || 0) + value);
    }
  }

  return flushed;
}

// WHAT THE TRACKER FLUSHES, through a Redis that keeps every HINCRBY.
let flushed: Map<string, number>;

function installRedis(): void {
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
  jest.spyOn(Redis, "getClient").mockReturnValue({
    pipeline: () => {
      const pipe: Record<string, unknown> = {
        set: () => {
          return pipe;
        },
        hincrby: (hashKey: string, field: string, increment: number) => {
          const at: string = `${hashKey} ${field}`;
          flushed.set(at, (flushed.get(at) || 0) + increment);
          return pipe;
        },
        expire: () => {
          return pipe;
        },
        exec: async (): Promise<Array<unknown>> => {
          return [];
        },
      };
      return pipe;
    },
  } as never);
}

async function trackerFlush(data: {
  tableName: string;
  rows: Array<JSONObject>;
  timestampColumn: string;
}): Promise<Map<string, number>> {
  flushed = new Map();
  TelemetryUsageIngestTracker.recordRows(data);
  await TelemetryUsageIngestTracker.flush();
  return flushed;
}

function sorted(map: Map<string, number>): Array<string> {
  return Array.from(map.entries())
    .map(([at, value]: [string, number]): string => {
      return `${at} = ${value}`;
    })
    .sort();
}

// The day of a flushed "hash key field": the hash key ends with it.
function dayOf(at: string): string {
  return at.match(/:(\d{4}-\d{2}-\d{2}) /)![1]!;
}

// The map the tracker counts into until its next flush.
function pendingMap(): Map<string, unknown> {
  return (
    TelemetryUsageIngestTracker as unknown as {
      pending: Map<string, unknown>;
    }
  ).pending;
}

// ROWS, drawn from a seed.
const EXCLUDED_METRIC: string = Array.from(TRACKER_EXCLUDED_METRIC_NAMES)[0]!;

const TEXT_PIECES: ReadonlyArray<string> = [
  "GET /api/v1/orders",
  "a",
  " ",
  "é",
  "日本語",
  "😀",
  "\uD800",
  "\uDC00",
  "ü-ß",
  "0123456789abcdef",
];

function textOf(random: SeededRandom, pieces: number): string {
  let text: string = "";
  for (let i: number = 0; i < pieces; i++) {
    text += TEXT_PIECES[random(TEXT_PIECES.length)]!;
  }
  return text;
}

function valueOf(random: SeededRandom, depth: number): unknown {
  switch (random(depth > 6 ? 7 : 10)) {
    case 0:
      return textOf(random, random(12));
    case 1:
      return random(1000);
    case 2:
      return random(2) === 0;
    case 3:
      return null;
    case 4:
      return BigInt(random(1000));
    case 5:
      return new Date(NOW.getTime() - random(1000000));
    case 6:
      return undefined;
    case 7: {
      const items: Array<unknown> = [];
      for (let i: number = random(4); i > 0; i--) {
        items.push(valueOf(random, depth + 1));
      }
      return items;
    }
    default: {
      const record: Record<string, unknown> = {};
      for (let i: number = random(4); i > 0; i--) {
        record[textOf(random, 1 + random(2))] = valueOf(random, depth + 1);
      }
      return record;
    }
  }
}

const PROJECT_IDS: ReadonlyArray<unknown> = [
  "11111111-1111-4111-8111-111111111111",
  "11111111-1111-4111-8111-111111111111",
  " 11111111-1111-4111-8111-111111111111 ",
  "22222222-2222-4222-8222-222222222222",
  "",
  undefined,
  42,
];
const ENTITY_IDS: ReadonlyArray<unknown> = [
  "33333333-3333-4333-8333-333333333333",
  "33333333-3333-4333-8333-333333333333",
  "33333333-3333-4333-8333-333333333333\t",
  "44444444-4444-4444-8444-444444444444",
  "",
  null,
];
const ENTITY_TYPES: ReadonlyArray<unknown> = [
  "Service",
  "Service",
  " Service",
  "Host",
  "",
  "   ",
  undefined,
  7,
];
const TIMESTAMPS: ReadonlyArray<unknown> = [
  "2026-10-22 10:15:30.123456789",
  "2026-10-22 23:59:59.999999999",
  "2026-10-23 00:00:00.000000000",
  "2026-10-22T10:15:30Z",
  "2026-10-21",
  "2026-1-2 00:00:00",
  "garbage",
  "",
  "+010000-01-01T00:00:00.000Z",
  new Date("2026-10-20T05:00:00.000Z"),
  // Year 10000: its ISO text is "+010000-01-01T00:00:00.000Z".
  new Date(253402300800000),
  new Date(Number.NaN),
  1761100000000,
  undefined,
];

interface Resource {
  projectId: unknown;
  primaryEntityId: unknown;
  primaryEntityType: unknown;
  // An exception's source; a metric's name.
  source: unknown;
  name: unknown;
}

function resourceOf(random: SeededRandom): Resource {
  return {
    projectId: PROJECT_IDS[random(PROJECT_IDS.length)],
    primaryEntityId: ENTITY_IDS[random(ENTITY_IDS.length)],
    primaryEntityType: ENTITY_TYPES[random(ENTITY_TYPES.length)],
    source: [ExceptionSource.Log, ExceptionSource.Span, undefined][random(3)],
    name: ["http.server.requests", "", EXCLUDED_METRIC, undefined][random(4)],
  };
}

function rowOf(
  random: SeededRandom,
  resource: Resource,
  timestampColumn: string,
  timestamp: unknown,
): JSONObject {
  const attributes: unknown =
    random(10) === 0
      ? [textOf(random, 2)]
      : {
          [EXCEPTION_SOURCE_ATTRIBUTE]: resource.source,
          "service.name": "checkout",
          "http.route": textOf(random, random(6)),
          nested: valueOf(random, 0),
        };

  const row: Record<string, unknown> = {
    _id: textOf(random, 3),
    projectId: resource.projectId,
    primaryEntityId: resource.primaryEntityId,
    primaryEntityType: resource.primaryEntityType,
    [timestampColumn]: timestamp,
    name: resource.name,
    attributes: attributes,
    attributeKeys: ["service.name", "http.route", textOf(random, 1)],
    body: textOf(random, random(60)),
    severityNumber: random(24),
    deep: valueOf(random, 0),
  };

  return row as JSONObject;
}

// A batch as ingest hands it over: runs of one resource's rows, now and then another's in between.
function batchOf(
  random: SeededRandom,
  timestampColumn: string,
): Array<JSONObject> {
  const resources: Array<Resource> = [];
  for (let i: number = 1 + random(5); i > 0; i--) {
    resources.push(resourceOf(random));
  }

  const rows: Array<JSONObject> = [];
  const runs: number = 1 + random(12);

  for (let run: number = 0; run < runs; run++) {
    const resource: Resource = resources[random(resources.length)]!;
    let timestamp: unknown = TIMESTAMPS[random(TIMESTAMPS.length)];

    for (let i: number = 1 + random(40); i > 0; i--) {
      if (random(8) === 0) {
        timestamp = TIMESTAMPS[random(TIMESTAMPS.length)];
      }

      const other: number = random(10);

      if (other === 0) {
        rows.push(null as unknown as JSONObject);
      } else if (other === 1) {
        rows.push(
          rowOf(
            random,
            resources[random(resources.length)]!,
            timestampColumn,
            timestamp,
          ),
        );
      } else {
        rows.push(rowOf(random, resource, timestampColumn, timestamp));
      }
    }
  }

  return rows;
}

const TABLES: ReadonlyArray<{ tableName: string; timestampColumn: string }> = [
  { tableName: AnalyticsTableName.Log, timestampColumn: "time" },
  { tableName: AnalyticsTableName.Span, timestampColumn: "startTime" },
  { tableName: AnalyticsTableName.Metric, timestampColumn: "time" },
  { tableName: AnalyticsTableName.ExceptionInstance, timestampColumn: "time" },
];

const RESOURCE_A: Resource = {
  projectId: "11111111-1111-4111-8111-111111111111",
  primaryEntityId: "33333333-3333-4333-8333-333333333333",
  primaryEntityType: "Service",
  source: undefined,
  name: undefined,
};

function logRows(
  count: number,
  resources: ReadonlyArray<Resource>,
  timestamp: (index: number) => unknown,
): Array<JSONObject> {
  const random: SeededRandom = seededRandom(12287);
  const rows: Array<JSONObject> = [];

  for (let i: number = 0; i < count; i++) {
    rows.push(
      rowOf(random, resources[i % resources.length]!, "time", timestamp(i)),
    );
  }

  return rows;
}

describe("usage metering files each row where the one before it went (#12287)", () => {
  beforeEach(() => {
    jest.useFakeTimers({ now: NOW });
    TelemetryUsageIngestTracker.reset();
    installRedis();
  });

  afterEach(() => {
    TelemetryUsageIngestTracker.reset();
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  test.each(TABLES)(
    "$tableName: counts every seeded batch as the tracker did before, row for row and byte for byte",
    async ({
      tableName,
      timestampColumn,
    }: {
      tableName: string;
      timestampColumn: string;
    }) => {
      const random: SeededRandom = seededRandom(12287 + tableName.length);
      let rowsCounted: number = 0;

      for (let batch: number = 0; batch < 60; batch++) {
        const rows: Array<JSONObject> = batchOf(random, timestampColumn);
        const expected: Map<string, number> = referenceFlush({
          tableName,
          rows,
          timestampColumn,
        });

        expect(
          sorted(await trackerFlush({ tableName, rows, timestampColumn })),
        ).toEqual(sorted(expected));

        for (const [at, value] of expected) {
          if (at.endsWith("|rows")) {
            rowsCounted += value;
          }
        }
      }

      // The batches held rows that count, not only rows that are skipped.
      expect(rowsCounted).toBeGreaterThan(500);
    },
  );

  test("10,000 rows of four services, one day: one lookup per service, and the day read once", async () => {
    const resources: Array<Resource> = [0, 1, 2, 3].map(
      (index: number): Resource => {
        return {
          ...RESOURCE_A,
          primaryEntityId: `3333333${index}-3333-4333-8333-333333333333`,
        };
      },
    );
    // A service's rows together, as a batch holds them: 2,500 of each.
    const rows: Array<JSONObject> = logRows(
      10_000,
      resources,
      (index: number): string => {
        return `2026-10-22 10:${String(index % 60).padStart(2, "0")}:00.000000000`;
      },
    ).sort((a: JSONObject, b: JSONObject): number => {
      return String(a["primaryEntityId"]).localeCompare(
        String(b["primaryEntityId"]),
      );
    });

    const extractUtcDay: SpyInstance<
      typeof TelemetryUsageIngestTracker.extractUtcDay
    > = jest.spyOn(TelemetryUsageIngestTracker, "extractUtcDay");
    const lookups: SpyInstance<Map<string, unknown>["get"]> = jest.spyOn(
      pendingMap(),
      "get",
    );

    TelemetryUsageIngestTracker.recordRows({
      tableName: AnalyticsTableName.Log,
      rows,
      timestampColumn: "time",
    });

    const days: number = extractUtcDay.mock.calls.length;
    const looked: number = lookups.mock.calls.length;
    extractUtcDay.mockRestore();
    lookups.mockRestore();

    expect(days).toBe(1);
    expect(looked).toBe(4);

    flushed = new Map();
    await TelemetryUsageIngestTracker.flush();
    expect(sorted(flushed)).toEqual(
      sorted(
        referenceFlush({
          tableName: AnalyticsTableName.Log,
          rows,
          timestampColumn: "time",
        }),
      ),
    );
    expect(
      Array.from(flushed.entries()).filter(([at]: [string, number]) => {
        return at.endsWith("|rows");
      }),
    ).toHaveLength(4);
  });

  test("rows of two services in turn are each counted where they belong, looked up each time", async () => {
    const resources: Array<Resource> = [
      RESOURCE_A,
      {
        ...RESOURCE_A,
        primaryEntityId: "44444444-4444-4444-8444-444444444444",
      },
    ];
    const rows: Array<JSONObject> = logRows(500, resources, () => {
      return "2026-10-22 10:00:00";
    });

    const lookups: SpyInstance<Map<string, unknown>["get"]> = jest.spyOn(
      pendingMap(),
      "get",
    );
    TelemetryUsageIngestTracker.recordRows({
      tableName: AnalyticsTableName.Log,
      rows,
      timestampColumn: "time",
    });
    const looked: number = lookups.mock.calls.length;
    lookups.mockRestore();

    expect(looked).toBe(500);

    flushed = new Map();
    await TelemetryUsageIngestTracker.flush();
    expect(sorted(flushed)).toEqual(
      sorted(
        referenceFlush({
          tableName: AnalyticsTableName.Log,
          rows,
          timestampColumn: "time",
        }),
      ),
    );
  });

  test("a run that passes midnight is counted under each day, its day read again once", async () => {
    const rows: Array<JSONObject> = logRows(
      200,
      [RESOURCE_A],
      (index: number): string => {
        return index < 120
          ? "2026-10-22 23:59:59.999999999"
          : "2026-10-23 00:00:00.000000001";
      },
    );

    const extractUtcDay: SpyInstance<
      typeof TelemetryUsageIngestTracker.extractUtcDay
    > = jest.spyOn(TelemetryUsageIngestTracker, "extractUtcDay");
    const result: Map<string, number> = await trackerFlush({
      tableName: AnalyticsTableName.Log,
      rows,
      timestampColumn: "time",
    });
    const days: number = extractUtcDay.mock.calls.length;
    extractUtcDay.mockRestore();

    expect(days).toBe(2);
    const counts: Record<string, number> = {};
    for (const [at, value] of result) {
      if (at.endsWith("|rows")) {
        counts[dayOf(at)] = value;
      }
    }
    expect(counts).toEqual({ "2026-10-22": 120, "2026-10-23": 80 });
  });

  test("a row without a project in a run is skipped, and the run goes on where it was", async () => {
    const rows: Array<JSONObject> = logRows(4, [RESOURCE_A], () => {
      return "2026-10-22 10:00:00";
    });
    rows.splice(2, 0, { ...rows[0]!, projectId: "  " });
    rows.splice(3, 0, { ...rows[0]!, primaryEntityId: undefined });

    const lookups: SpyInstance<Map<string, unknown>["get"]> = jest.spyOn(
      pendingMap(),
      "get",
    );
    TelemetryUsageIngestTracker.recordRows({
      tableName: AnalyticsTableName.Log,
      rows,
      timestampColumn: "time",
    });
    const looked: number = lookups.mock.calls.length;
    lookups.mockRestore();

    expect(looked).toBe(1);

    flushed = new Map();
    await TelemetryUsageIngestTracker.flush();
    expect(sorted(flushed)).toEqual(
      sorted(
        referenceFlush({
          tableName: AnalyticsTableName.Log,
          rows,
          timestampColumn: "time",
        }),
      ),
    );
    expect(
      Array.from(flushed.entries()).find(([at]: [string, number]) => {
        return at.endsWith("|rows");
      })![1],
    ).toBe(4);
  });

  test("an id written with spaces around it is the same service as one without", async () => {
    const rows: Array<JSONObject> = logRows(
      6,
      [
        RESOURCE_A,
        {
          ...RESOURCE_A,
          projectId: ` ${String(RESOURCE_A.projectId)} `,
          primaryEntityType: "Service ",
        },
      ],
      () => {
        return "2026-10-22 10:00:00";
      },
    );

    const result: Map<string, number> = await trackerFlush({
      tableName: AnalyticsTableName.Log,
      rows,
      timestampColumn: "time",
    });

    expect(sorted(result)).toEqual(
      sorted(
        referenceFlush({
          tableName: AnalyticsTableName.Log,
          rows,
          timestampColumn: "time",
        }),
      ),
    );
    expect(result.size).toBe(2);
  });

  test("a timestamp the day cannot be read from is counted under today, and the next row's day is read from its own", async () => {
    const rows: Array<JSONObject> = logRows(
      3,
      [RESOURCE_A],
      (index: number): string => {
        return ["2026-10-20 10:00:00", "garbage", "2026-10-20 11:00:00"][
          index
        ]!;
      },
    );

    const result: Map<string, number> = await trackerFlush({
      tableName: AnalyticsTableName.Log,
      rows,
      timestampColumn: "time",
    });

    const days: Array<string> = Array.from(result.keys())
      .filter((at: string): boolean => {
        return at.endsWith("|rows");
      })
      .map((at: string): string => {
        return dayOf(at);
      })
      .sort();
    // NOW is 2026-10-22.
    expect(days).toEqual(["2026-10-20", "2026-10-22"]);
    expect(sorted(result)).toEqual(
      sorted(
        referenceFlush({
          tableName: AnalyticsTableName.Log,
          rows,
          timestampColumn: "time",
        }),
      ),
    );
  });

  test("an excluded metric inside a run is skipped, and the run goes on", async () => {
    const rows: Array<JSONObject> = logRows(5, [RESOURCE_A], () => {
      return "2026-10-22 10:00:00";
    }).map((row: JSONObject, index: number): JSONObject => {
      return { ...row, name: index === 2 ? EXCLUDED_METRIC : "cpu.usage" };
    });

    const result: Map<string, number> = await trackerFlush({
      tableName: AnalyticsTableName.Metric,
      rows,
      timestampColumn: "time",
    });

    expect(
      Array.from(result.entries()).find(([at]: [string, number]) => {
        return at.endsWith("|rows");
      })![1],
    ).toBe(4);
    expect(sorted(result)).toEqual(
      sorted(
        referenceFlush({
          tableName: AnalyticsTableName.Metric,
          rows,
          timestampColumn: "time",
        }),
      ),
    );
  });

  test("exceptions from logs and from spans in turn are each counted in their own bucket", async () => {
    const rows: Array<JSONObject> = logRows(
      40,
      [
        { ...RESOURCE_A, source: ExceptionSource.Log },
        { ...RESOURCE_A, source: ExceptionSource.Span },
        { ...RESOURCE_A, source: undefined },
      ],
      () => {
        return "2026-10-22 10:00:00";
      },
    );

    const result: Map<string, number> = await trackerFlush({
      tableName: AnalyticsTableName.ExceptionInstance,
      rows,
      timestampColumn: "time",
    });

    expect(sorted(result)).toEqual(
      sorted(
        referenceFlush({
          tableName: AnalyticsTableName.ExceptionInstance,
          rows,
          timestampColumn: "time",
        }),
      ),
    );
    expect(result.size).toBe(4);
  });
});

describe("a string is sized by its UTF-8 bytes, not a character at a time (#12287)", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test.each([
    ["empty", ""],
    ["ASCII", "GET /api/v1/orders/:id 200"],
    ["Latin-1", "café crème brûlée"],
    ["CJK", "日本語のログ"],
    ["an emoji", "deploy 🚀 done"],
    ["a lone high surrogate", "a\uD800b"],
    ["a lone low surrogate", "a\uDC00b"],
    ["a long body", "x".repeat(100_000) + "é"],
  ])("%s: the bytes counted before", (_name: string, text: string) => {
    expect(TelemetryUsageIngestTracker.estimateValueBytes(text)).toBe(
      referenceValueBytes(text, 0),
    );
    expect(TelemetryUsageIngestTracker.estimateValueBytes(text)).toBe(
      Buffer.byteLength(text, "utf8") + 1,
    );
  });

  test("a 1 MiB body is sized without a pass over its characters", () => {
    const body: string = "a".repeat(1024 * 1024);
    const charCodeAt: SpyInstance<typeof String.prototype.charCodeAt> =
      jest.spyOn(String.prototype, "charCodeAt");

    const bytes: number = TelemetryUsageIngestTracker.estimateRowBytes({
      body,
      attributes: { "service.name": "checkout" },
    });
    const walked: number = charCodeAt.mock.calls.length;
    charCodeAt.mockRestore();

    expect(walked).toBe(0);
    expect(bytes).toBe(
      referenceRowBytes({ body, attributes: { "service.name": "checkout" } }),
    );
  });

  test("values nested past four levels count one byte, as before", () => {
    const deep: JSONObject = {
      a: { b: { c: { d: { e: { f: "a long string past the cut" } } } } },
    };

    expect(TelemetryUsageIngestTracker.estimateRowBytes(deep)).toBe(
      referenceRowBytes(deep),
    );
  });
});
