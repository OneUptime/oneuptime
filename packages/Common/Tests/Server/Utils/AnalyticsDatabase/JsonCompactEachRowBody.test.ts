import JsonCompactEachRowBody, {
  JSON_COMPACT_EACH_ROW_INSERT_SETTINGS,
  JSON_COMPACT_EACH_ROW_WITH_NAMES,
  JsonCompactEachRowLines,
  isJsonCompactEachRowLines,
  isJsonCompactInsertEnabled,
} from "../../../../Server/Utils/AnalyticsDatabase/JsonCompactEachRowBody";
import JsonEachRowBody, {
  JSON_EACH_ROW_CHUNK_CHARS,
} from "../../../../Server/Utils/AnalyticsDatabase/JsonEachRowBody";
import { JSONObject, JSONValue } from "../../../../Types/JSON";
import { NodeValuesEncoder } from "@clickhouse/client/dist/utils/encoder";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { Mock, SpyInstance } from "jest-mock";
import {
  SeededRandom,
  seededRandom,
  shuffled,
} from "../../../Helpers/SeededRandom";

/*
 * ---------------------------------------------------------------------------
 * AN INSERT'S COLUMNS NAMED ONCE, NOT IN EVERY ROW (#12225).
 *
 * insertJsonRows writes its rows as JSONCompactEachRowWithNames: one line
 * naming the columns, then each row as an array of its values. These tests
 * read such a body back the way ClickHouse does, by the names on its first
 * line, and hold every row to what JSONEachRow sends for it: the keys
 * JSON.stringify writes, with the same values. A row that leaves out a key
 * that another row writes reads back as a null in that column, which is
 * only allowed where the column says a null is the same as leaving it out.
 * Every other row goes as JSONEachRow (encode returns null). What
 * ClickHouse then stores, both ways, is InsertBodyClickhouse's to show.
 * ---------------------------------------------------------------------------
 */

const clientEncoder: NodeValuesEncoder = new NodeValuesEncoder();

interface ReadBack {
  columns: Array<string>;
  rows: Array<JSONObject>;
}

// A body read the way ClickHouse reads it: by the names on its first line.
function readBack(chunks: Array<Buffer>): ReadBack {
  const lines: Array<string> = Buffer.concat(chunks)
    .toString("utf-8")
    .split("\n");

  // Every line, the last too, ends in a line feed.
  expect(lines.pop()).toBe("");

  const columns: Array<string> = JSON.parse(lines[0]!) as Array<string>;

  return {
    columns: columns,
    rows: lines.slice(1).map((line: string): JSONObject => {
      const values: Array<JSONValue | null> = JSON.parse(
        line,
      ) as Array<JSONValue | null>;

      expect(values).toHaveLength(columns.length);

      return Object.fromEntries(
        columns.map((column: string, index: number) => {
          return [column, values[index]];
        }),
      ) as JSONObject;
    }),
  };
}

/*
 * What JSONEachRow sends for a row, read back - with a null in each of
 * `columns` the row does not write.
 */
function sentAsJsonEachRow(
  row: JSONObject,
  columns: Array<string> = [],
): JSONObject {
  const sent: JSONObject = JSON.parse(JSON.stringify(row)) as JSONObject;

  for (const column of columns) {
    if (!Object.prototype.hasOwnProperty.call(sent, column)) {
      Object.defineProperty(sent, column, {
        value: null,
        enumerable: true,
        writable: true,
        configurable: true,
      });
    }
  }

  return sent;
}

function everyColumnMayBeNull(): boolean {
  return true;
}

const TEXTS: Array<string> = [
  "",
  "plain",
  "naïve café",
  "日本語のログ",
  "🚀 launch",
  `${String.fromCharCode(0x2028)} and ${String.fromCharCode(0x2029)}`,
  'quotes " and \\ backslashes',
  "line\nbreak\ttab\u0000nul",
  "\ud800 lone high surrogate",
  "lone low \udc00",
  "x".repeat(5000),
];

// A row as the ingest builders write them: every key, always, in one order.
function builderRow(random: SeededRandom, index: number): JSONObject {
  const text: () => string = (): string => {
    return TEXTS[random(TEXTS.length)]!;
  };

  return {
    _id: `019a1f2e-1b40-7000-8000-${index.toString(16).padStart(12, "0")}`,
    projectId: "6f0d8bb1-6c55-4a39-a0a9-6b0a4a4e5a10",
    time: "2026-10-17 10:11:12.345678901",
    timeUnixNano: "1792231872345678901",
    severityNumber: random(24),
    body: random() < 0.05 ? "y".repeat(JSON_EACH_ROW_CHUNK_CHARS * 2) : text(),
    attributes: {
      "resource.service.name": text(),
      "http.status_code": random() < 0.5 ? 200 : "500",
      ratio: random(),
      list: [text(), 1, true, null],
      nested: { deeper: text() },
    },
    attributeKeys: ["resource.service.name", "http.status_code", "ratio"],
    isRoot: random() < 0.5,
    traceId: random() < 0.5 ? null : "7d90a3b6c9dcef0215283b4e6174879a",
    when: new Date(Date.UTC(2026, 9, 17, 10, 11, 12)) as unknown as JSONValue,
    notANumber: Number.NaN,
  };
}

function builderRows(seed: number, count: number): Array<JSONObject> {
  const random: SeededRandom = seededRandom(seed);
  const rows: Array<JSONObject> = [];

  for (let i: number = 0; i < count; i++) {
    rows.push(builderRow(random, i));
  }

  return rows;
}

describe("JsonCompactEachRowBody.encode: the columns once, then each row's values", () => {
  test("rows of one builder: the first row's keys on the first line, then each row's values in that order", () => {
    const rows: Array<JSONObject> = [
      { _id: "a", name: "GET /", value: 1.5, attributes: { k: "v" } },
      { _id: "b", name: "POST /", value: null, attributes: {} },
    ];

    const chunks: Array<Buffer> | null = JsonCompactEachRowBody.encode(
      rows,
      everyColumnMayBeNull,
    );

    expect(Buffer.concat(chunks!).toString("utf-8")).toBe(
      '["_id","name","value","attributes"]\n' +
        '["a","GET /",1.5,{"k":"v"}]\n' +
        '["b","POST /",null,{}]\n',
    );
  });

  test("2,000 rows of every kind read back as the rows JSONEachRow sends", () => {
    const rows: Array<JSONObject> = builderRows(12225, 2000);

    const chunks: Array<Buffer> | null = JsonCompactEachRowBody.encode(
      rows,
      everyColumnMayBeNull,
    );
    const read: ReadBack = readBack(chunks!);

    expect(read.columns).toEqual(Object.keys(rows[0]!));
    expect(read.rows).toEqual(
      rows.map((row: JSONObject) => {
        return sentAsJsonEachRow(row);
      }),
    );
    expect(chunks!.length).toBeGreaterThan(10);
  });

  test("each row's line is what the ClickHouse client writes for its values", () => {
    const rows: Array<JSONObject> = builderRows(7, 300);
    const columns: Array<string> = Object.keys(rows[0]!);

    const chunks: Array<Buffer> | null = JsonCompactEachRowBody.encode(
      rows,
      everyColumnMayBeNull,
    );

    expect(
      Buffer.concat(chunks!).equals(
        Buffer.from(
          clientEncoder.encodeValues(
            [
              columns,
              ...rows.map((row: JSONObject) => {
                return columns.map((column: string) => {
                  return row[column];
                });
              }),
            ],
            "JSONCompactEachRowWithNames",
          ) as string,
          "utf-8",
        ),
      ),
    ).toBe(true);
  });

  test("a row writes only what JSON.stringify writes: no key whose value is undefined, a function or a symbol", () => {
    const rows: Array<JSONObject> = [
      { a: 1, b: "kept", c: undefined } as unknown as JSONObject,
      {
        a: 2,
        b: (): string => {
          return "a function";
        },
        c: Symbol("s"),
      } as unknown as JSONObject,
      { a: 3, b: "kept", c: 0 },
    ];

    const read: ReadBack = readBack(
      JsonCompactEachRowBody.encode(rows, everyColumnMayBeNull)!,
    );

    expect(read.columns).toEqual(["a", "b", "c"]);
    expect(read.rows).toEqual([
      { a: 1, b: "kept", c: null },
      { a: 2, b: null, c: null },
      { a: 3, b: "kept", c: 0 },
    ]);
  });

  test("rows that write different keys, in different orders: every key named once, and a null where a row has none", () => {
    const random: SeededRandom = seededRandom(42);
    const rows: Array<JSONObject> = builderRows(42, 500).map(
      (row: JSONObject) => {
        // Some keys left out, in a shuffled order, and now and then one more.
        const kept: Array<string> = shuffled(
          Object.keys(row).filter(() => {
            return random() < 0.8;
          }),
          random,
        );

        const reordered: JSONObject = {};
        for (const key of kept) {
          reordered[key] = row[key]!;
        }
        if (random() < 0.1) {
          reordered["onlySome"] = "extra";
        }

        return reordered;
      },
    );

    const read: ReadBack = readBack(
      JsonCompactEachRowBody.encode(rows, everyColumnMayBeNull)!,
    );

    // The keys in the order the rows first write them.
    const firstWritten: Array<string> = [];
    for (const row of rows) {
      for (const key of Object.keys(row)) {
        if (!firstWritten.includes(key)) {
          firstWritten.push(key);
        }
      }
    }

    expect(read.columns).toEqual(firstWritten);
    expect(read.rows).toEqual(
      rows.map((row: JSONObject) => {
        return sentAsJsonEachRow(row, firstWritten);
      }),
    );
  });

  /*
   * A batch is one submission's rows after another's: rows that write other
   * keys come in runs. A run at the end, or one across the middle, is seen
   * before any row is written, so each row is written once.
   */
  test("rows of two builders, one after the other: each row written once", () => {
    const one: Array<JSONObject> = builderRows(3, 40);
    const other: Array<JSONObject> = builderRows(4, 40).map(
      (row: JSONObject): JSONObject => {
        // Another builder's rows: one key fewer, and one more.
        return {
          ...Object.fromEntries(
            Object.entries(row).filter(([key]: [string, JSONValue]) => {
              return key !== "isRoot";
            }),
          ),
          duplicateOf: "x",
        } as JSONObject;
      },
    );

    const batches: Array<Array<JSONObject>> = [
      [...one, ...other],
      [...one.slice(0, 10), ...other, ...one.slice(10)],
      [...one, ...other, ...one],
    ];

    for (const rows of batches) {
      const stringify: SpyInstance<
        (...args: Parameters<typeof JSON.stringify>) => string
      > = jest.spyOn(JSON, "stringify");
      let chunks: Array<Buffer> | null;

      try {
        chunks = JsonCompactEachRowBody.encode(rows, everyColumnMayBeNull);
        // The header, then each row.
        expect(stringify).toHaveBeenCalledTimes(1 + rows.length);
      } finally {
        stringify.mockRestore();
      }

      const read: ReadBack = readBack(chunks!);
      expect(read.rows).toEqual(
        rows.map((row: JSONObject) => {
          return sentAsJsonEachRow(row, read.columns);
        }),
      );
    }
  });

  test("a row that leaves out a column where a null is not the same: null, so the rows go as JSONEachRow", () => {
    const mayBeNull: (column: string) => boolean = (
      column: string,
    ): boolean => {
      return column !== "nullableWithDefault";
    };

    // Every row writes it: nothing is left out, and nothing is asked.
    expect(
      JsonCompactEachRowBody.encode(
        [
          { a: 1, nullableWithDefault: "x" },
          { nullableWithDefault: null, a: 2 },
        ],
        mayBeNull,
      ),
    ).not.toBeNull();

    // One row leaves it out, or holds undefined: it would read back as NULL.
    expect(
      JsonCompactEachRowBody.encode(
        [{ a: 1, nullableWithDefault: "x" }, { a: 2 }],
        mayBeNull,
      ),
    ).toBeNull();
    expect(
      JsonCompactEachRowBody.encode(
        [
          { a: 1, nullableWithDefault: "x" },
          { a: 2, nullableWithDefault: undefined } as unknown as JSONObject,
        ],
        mayBeNull,
      ),
    ).toBeNull();

    // Another column left out is fine.
    expect(
      readBack(
        JsonCompactEachRowBody.encode(
          [{ a: 1, nullableWithDefault: "x" }, { nullableWithDefault: "y" }],
          mayBeNull,
        )!,
      ).rows,
    ).toEqual([
      { a: 1, nullableWithDefault: "x" },
      { a: null, nullableWithDefault: "y" },
    ]);
  });

  test("only a column some row leaves out is asked about", () => {
    const mayBeNull: Mock<(column: string) => boolean> = jest.fn(
      (): boolean => {
        return true;
      },
    );

    JsonCompactEachRowBody.encode(
      [
        { a: 1, b: 2, c: 3 },
        { a: 4, c: 6 },
        { c: 9, a: 7, b: 8 },
      ],
      mayBeNull,
    );

    expect(mayBeNull.mock.calls).toEqual([["b"]]);

    mayBeNull.mockClear();
    JsonCompactEachRowBody.encode(builderRows(1, 50), mayBeNull);
    expect(mayBeNull).not.toHaveBeenCalled();
  });

  test("a row JSON.stringify writes some other way goes as JSONEachRow", () => {
    class WithToJson {
      public a: number = 1;

      public toJSON(): JSONObject {
        return { b: 2 };
      }
    }

    const others: Array<unknown> = [
      {
        a: 1,
        toJSON: (): JSONObject => {
          return { b: 2 };
        },
      },
      new WithToJson(),
      [1, 2, 3],
      null,
      "a string",
      42,
    ];

    for (const other of others) {
      for (const rows of [[other], [{ a: 1 }, other], [other, { a: 1 }]]) {
        expect(
          JsonCompactEachRowBody.encode(
            rows as Array<JSONObject>,
            everyColumnMayBeNull,
          ),
        ).toBeNull();
      }
    }
  });

  test("a row of a class, or with no prototype, writes its own enumerable keys, as JSON.stringify does", () => {
    class Row {
      public a: number;
      public b: string;

      public constructor(a: number) {
        this.a = a;
        this.b = `row ${a}`;
        Object.defineProperty(this, "hidden", {
          value: "not enumerable",
          enumerable: false,
        });
      }

      public get computed(): string {
        return "on the prototype";
      }
    }

    (Row.prototype as unknown as JSONObject)["inherited"] = "enumerable";

    const bare: JSONObject = Object.create(null) as JSONObject;
    bare["a"] = 3;
    bare["b"] = "bare";

    for (const rows of [
      [new Row(1), new Row(2)],
      [bare, { a: 4, b: "plain" }],
      [{ a: 5, b: "plain" }, new Row(6), bare],
    ] as Array<Array<JSONObject>>) {
      const read: ReadBack = readBack(
        JsonCompactEachRowBody.encode(rows, everyColumnMayBeNull)!,
      );

      expect(read.columns).toEqual(["a", "b"]);
      expect(read.rows).toEqual(
        rows.map((row: JSONObject) => {
          return sentAsJsonEachRow(row);
        }),
      );
    }
  });

  test("a key named __proto__ is a column like any other", () => {
    const withProtoKey: (a: number) => JSONObject = (a: number): JSONObject => {
      const built: JSONObject = { a: a };
      Object.defineProperty(built, "__proto__", {
        value: "kept",
        enumerable: true,
        writable: true,
        configurable: true,
      });
      return built;
    };
    const protoKeyOf: (row: JSONObject) => unknown = (
      row: JSONObject,
    ): unknown => {
      return Object.getOwnPropertyDescriptor(row, "__proto__")?.value;
    };

    // Rows of one builder.
    let read: ReadBack = readBack(
      JsonCompactEachRowBody.encode(
        [withProtoKey(1), withProtoKey(2)],
        everyColumnMayBeNull,
      )!,
    );
    expect(read.columns).toEqual(["a", "__proto__"]);
    expect(read.rows.map(protoKeyOf)).toEqual(["kept", "kept"]);

    // A row that leaves it out gets a null, as for any column.
    read = readBack(
      JsonCompactEachRowBody.encode(
        [withProtoKey(1), { a: 2 }],
        everyColumnMayBeNull,
      )!,
    );
    expect(read.columns).toEqual(["a", "__proto__"]);
    expect(read.rows.map(protoKeyOf)).toEqual(["kept", null]);
  });

  test("a key added to Object.prototype is not a column, as JSON.stringify writes none", () => {
    const rows: Array<JSONObject> = builderRows(3, 20);
    const expected: Array<Buffer> | null = JsonCompactEachRowBody.encode(
      rows,
      everyColumnMayBeNull,
    );

    Object.defineProperty(Object.prototype, "polluted", {
      value: "from the prototype",
      enumerable: true,
      writable: true,
      configurable: true,
    });

    try {
      const chunks: Array<Buffer> | null = JsonCompactEachRowBody.encode(
        rows,
        everyColumnMayBeNull,
      );

      expect(Buffer.concat(chunks!).equals(Buffer.concat(expected!))).toBe(
        true,
      );
    } finally {
      delete (Object.prototype as unknown as JSONObject)["polluted"];
    }
  });

  test("pieces end where a row ends, and are cut once they reach the size", () => {
    for (const rows of [
      builderRows(11, 500),
      // Rows that write different keys go the other way, in pieces too.
      builderRows(12, 500).map((row: JSONObject, index: number) => {
        if (index % 3 === 0) {
          delete row["traceId"];
        }
        return row;
      }),
    ]) {
      const chunks: Array<Buffer> | null = JsonCompactEachRowBody.encode(
        rows,
        everyColumnMayBeNull,
        4096,
      );

      expect(chunks!.length).toBeGreaterThan(10);

      for (const chunk of chunks!) {
        expect(chunk[chunk.length - 1]).toBe(0x0a);
        for (const line of chunk.toString("utf-8").slice(0, -1).split("\n")) {
          expect(Array.isArray(JSON.parse(line))).toBe(true);
        }
      }

      for (const chunk of chunks!.slice(0, -1)) {
        expect(chunk.toString("utf-8").length).toBeGreaterThanOrEqual(4096);
      }

      // The first piece opens with the names.
      expect(chunks![0]!.toString("utf-8").startsWith('["_id",')).toBe(true);
      expect(
        Buffer.concat(chunks!).equals(
          Buffer.concat(
            JsonCompactEachRowBody.encode(rows, everyColumnMayBeNull)!,
          ),
        ),
      ).toBe(true);
    }
  });

  test("no rows, no body", () => {
    expect(JsonCompactEachRowBody.encode([], everyColumnMayBeNull)).toEqual([]);
  });

  test("a row JSON.stringify cannot write throws, as it does for JSONEachRow", () => {
    const big: JSONObject = { a: BigInt(1) as unknown as number };

    let jsonEachRowError: Error | null = null;
    try {
      JsonEachRowBody.encode([{ a: 1 }, big]);
    } catch (error) {
      jsonEachRowError = error as Error;
    }

    expect(jsonEachRowError).toBeInstanceOf(TypeError);

    for (const rows of [
      [{ a: 1 }, big],
      [{ a: 1, b: 2 }, big],
    ]) {
      expect(() => {
        return JsonCompactEachRowBody.encode(rows, everyColumnMayBeNull);
      }).toThrow(jsonEachRowError!.message);
    }
  });
});

describe("JsonCompactEachRowBody: the bytes", () => {
  /*
   * A span as OtelTracesIngestService.buildSpanRow writes it for a server
   * span of an HTTP service, and a gauge point as OtelMetricsIngestService
   * writes it: the rows most of a busy install's inserts carry.
   */
  function spanRow(index: number): JSONObject {
    return {
      _id: `019a1f2e-1b40-7000-8000-${index.toString(16).padStart(12, "0")}`,
      createdAt: "2026-10-17 10:15:00",
      projectId: "6f0d8bb1-6c55-4a39-a0a9-6b0a4a4e5a10",
      primaryEntityId: "0e8f0b4c-2f5e-4c9a-9a52-8b6b2d3f1c22",
      primaryEntityType: "OpenTelemetry",
      entityKeys: ["service:checkout", "host:web-01"],
      serviceEntityKey: "service:checkout",
      hostEntityKey: "host:web-01",
      k8sPodEntityKey: "",
      k8sNodeEntityKey: "",
      k8sClusterEntityKey: "",
      containerEntityKey: "",
      startTime: "2026-10-17 10:11:12.345678901",
      endTime: "2026-10-17 10:11:12.365678901",
      startTimeUnixNano: "1792231872345678901",
      endTimeUnixNano: "1792231872365678901",
      durationUnixNano: "20000000",
      traceId: "7d90a3b6c9dcef0215283b4e6174879a",
      spanId: "7f92a5b8cbdef104",
      sessionId: "",
      parentSpanId: "35485b6e8194a7ba",
      traceState: "",
      attributes: {
        "http.request.method": "GET",
        "http.route": "/api/orders/:id",
        "http.response.status_code": 200,
        "url.path": `/api/orders/${index}`,
        "server.address": "checkout",
      },
      attributeKeys: [
        "http.request.method",
        "http.response.status_code",
        "http.route",
        "server.address",
        "url.path",
      ],
      statusCode: 0,
      statusMessage: "",
      name: "GET /api/orders/:id",
      kind: "SPAN_KIND_SERVER",
      events: [],
      links: [],
      hasException: false,
      isRootSpan: false,
      isEntrySpan: true,
      isLlmSpan: false,
      llmSystem: "",
      llmOperation: "",
      llmRequestModel: "",
      llmResponseModel: "",
      llmAgentName: "",
      llmToolName: "",
      llmInputTokens: 0,
      llmOutputTokens: 0,
      llmTotalTokens: 0,
      llmCost: 0,
      llmConversationId: "",
      llmUserId: "",
      llmUserEmail: "",
      llmTeam: "",
      llmCallKind: "",
      llmIssues: [],
      retentionDate: "2026-11-16 10:15:00",
    };
  }

  function gaugeRow(index: number): JSONObject {
    return {
      _id: `019a1f2e-1b40-7000-8000-${index.toString(16).padStart(12, "0")}`,
      createdAt: "2026-10-17 10:15:00",
      projectId: "6f0d8bb1-6c55-4a39-a0a9-6b0a4a4e5a10",
      primaryEntityId: "0e8f0b4c-2f5e-4c9a-9a52-8b6b2d3f1c22",
      primaryEntityType: "OpenTelemetry",
      entityKeys: ["service:checkout", "host:web-01"],
      serviceEntityKey: "service:checkout",
      hostEntityKey: "host:web-01",
      k8sPodEntityKey: "",
      k8sNodeEntityKey: "",
      k8sClusterEntityKey: "",
      containerEntityKey: "",
      name: "process.runtime.nodejs.memory.heap.used",
      time: "2026-10-17 10:12:59",
      timeUnixNano: "1792231979000000000",
      metricPointType: "Gauge",
      aggregationTemporality: null,
      isMonotonic: null,
      attributes: { "process.pid": 4242, "service.instance.id": "a1b2c3" },
      attributeKeys: ["process.pid", "service.instance.id"],
      value: 123456789 + index,
      count: null,
      sum: null,
      min: null,
      max: null,
      bucketCounts: [],
      explicitBounds: [],
      scale: 0,
      zeroCount: 0,
      positiveOffset: 0,
      positiveBucketCounts: [],
      negativeOffset: 0,
      negativeBucketCounts: [],
      summaryQuantiles: [],
      summaryValues: [],
      traceId: null,
      spanId: null,
      retentionDate: "2026-11-01 10:15:00",
      startTime: null,
      startTimeUnixNano: null,
    };
  }

  function bytesOf(chunks: Array<Buffer>): number {
    return chunks.reduce((total: number, chunk: Buffer) => {
      return total + chunk.byteLength;
    }, 0);
  }

  test.each([
    ["span", spanRow, 0.4],
    ["gauge point", gaugeRow, 0.45],
  ] as Array<[string, (index: number) => JSONObject, number]>)(
    "a batch of a thousand %s rows is at least the share less given",
    (
      _kind: string,
      row: (index: number) => JSONObject,
      atLeastLess: number,
    ) => {
      const rows: Array<JSONObject> = Array.from(
        { length: 1000 },
        (_unused: unknown, index: number) => {
          return row(index);
        },
      );

      const jsonEachRow: number = bytesOf(JsonEachRowBody.encode(rows));
      const compact: number = bytesOf(
        JsonCompactEachRowBody.encode(rows, everyColumnMayBeNull)!,
      );

      expect(1 - compact / jsonEachRow).toBeGreaterThanOrEqual(atLeastLess);
    },
  );
});

describe("JsonCompactEachRowBody: the format, its settings and its switch", () => {
  const saved: string | undefined =
    process.env["CLICKHOUSE_INSERT_JSON_COMPACT"];

  afterEach(() => {
    if (saved === undefined) {
      delete process.env["CLICKHOUSE_INSERT_JSON_COMPACT"];
    } else {
      process.env["CLICKHOUSE_INSERT_JSON_COMPACT"] = saved;
    }
  });

  test("the format, and the settings that say how ClickHouse reads it", () => {
    expect(JSON_COMPACT_EACH_ROW_WITH_NAMES).toBe(
      "JSONCompactEachRowWithNames",
    );
    expect(JSON_COMPACT_EACH_ROW_INSERT_SETTINGS).toEqual({
      input_format_with_names_use_header: 1,
      input_format_null_as_default: 1,
    });
  });

  test("on unless CLICKHOUSE_INSERT_JSON_COMPACT says false, 0 or no", () => {
    delete process.env["CLICKHOUSE_INSERT_JSON_COMPACT"];
    expect(isJsonCompactInsertEnabled()).toBe(true);

    for (const on of ["", "true", "1", "yes", "anything"]) {
      process.env["CLICKHOUSE_INSERT_JSON_COMPACT"] = on;
      expect(isJsonCompactInsertEnabled()).toBe(true);
    }

    for (const off of ["false", "0", "no", " FALSE ", "No"]) {
      process.env["CLICKHOUSE_INSERT_JSON_COMPACT"] = off;
      expect(isJsonCompactInsertEnabled()).toBe(false);
    }
  });
});

/*
 * ---------------------------------------------------------------------------
 * ROWS UNDER THE NAMES GIVEN: ONE NAMES LINE FOR EVERY BATCH (#12225).
 *
 * This is what a worker posts to the telemetry-writer tier. Its rows go
 * under a names line of every column of the table's model, in the model's
 * order, whatever keys they write. So the writer can insert the posts of
 * many workers, whose builders write other keys in other orders, as one.
 * Each row must read back as JSONEachRow sends it, with a null in each
 * column it does not write.
 * ---------------------------------------------------------------------------
 */

// Every key builderRow writes and two more, in another order: a model's columns.
const MODEL_COLUMNS: Array<string> = [
  "projectId",
  "_id",
  "time",
  "timeUnixNano",
  "severityNumber",
  "body",
  "attributes",
  "attributeKeys",
  "isRoot",
  "traceId",
  "when",
  "notANumber",
  "spanId",
  "observedTimeUnixNano",
];

const MODEL_NAMES_LINE: string = JSON.stringify(MODEL_COLUMNS) + "\n";

function readUnderNames(lines: JsonCompactEachRowLines): ReadBack {
  return readBack([lines.names, ...lines.chunks]);
}

function underModelNames(rows: Array<JSONObject>): JsonCompactEachRowLines {
  const lines: JsonCompactEachRowLines | null =
    JsonCompactEachRowBody.encodeUnderNames(
      rows,
      MODEL_COLUMNS,
      everyColumnMayBeNull,
    );

  if (!lines) {
    throw new Error("the rows did not go under the names");
  }

  return lines;
}

function expectSentAsJsonEachRow(rows: Array<JSONObject>): void {
  const lines: JsonCompactEachRowLines = underModelNames(rows);
  const read: ReadBack = readUnderNames(lines);

  expect(lines.names.toString("utf-8")).toBe(MODEL_NAMES_LINE);
  expect(lines.rowCount).toBe(rows.length);
  expect(read.columns).toEqual(MODEL_COLUMNS);
  expect(read.rows).toEqual(
    rows.map((row: JSONObject) => {
      return sentAsJsonEachRow(row, MODEL_COLUMNS);
    }),
  );
}

// Another builder's rows: fewer keys, in another order, and one more.
function otherBuilderRows(seed: number, count: number): Array<JSONObject> {
  return builderRows(seed, count).map((row: JSONObject): JSONObject => {
    const kept: Array<[string, JSONValue]> = Object.entries(row)
      .filter(([key]: [string, JSONValue]) => {
        return key !== "attributes" && key !== "isRoot";
      })
      .reverse();

    return {
      ...Object.fromEntries(kept),
      spanId: "7f92a5b8cbdef104",
    } as JSONObject;
  });
}

describe("JsonCompactEachRowBody.encodeUnderNames: every batch under the same names line", () => {
  test("rows of one builder: the names given, in their order, and a null in each column the rows leave out", () => {
    expectSentAsJsonEachRow(builderRows(21, 300));
  });

  test("rows of builders that write other keys in other orders get the same names line, alone or mixed", () => {
    const one: Array<JSONObject> = builderRows(22, 100);
    const other: Array<JSONObject> = otherBuilderRows(23, 100);
    const alternating: Array<JSONObject> = [];

    for (let i: number = 0; i < 100; i++) {
      alternating.push(one[i]!, other[i]!);
    }

    for (const rows of [
      one,
      other,
      [...one, ...other],
      [...other, ...one],
      alternating,
      shuffled([...one, ...other], seededRandom(24)),
    ]) {
      expectSentAsJsonEachRow(rows);
    }
  });

  test("rows that write any of the columns, in any order, some left unwritten: each reads back as JSONEachRow sends it", () => {
    for (const seed of [1, 2, 3, 4, 5]) {
      const random: SeededRandom = seededRandom(1225 + seed);
      const source: Array<JSONObject> = builderRows(seed, 600);
      const rows: Array<JSONObject> = [];
      let previous: Array<string> = [];

      for (const row of source) {
        /*
         * Runs of rows that write the same keys in the same order, as one
         * builder's do, broken by rows that write others.
         */
        const keys: Array<string> =
          previous.length > 0 && random() < 0.6
            ? previous
            : shuffled(
                MODEL_COLUMNS.filter(() => {
                  return random() < 0.7;
                }),
                random,
              );
        const written: JSONObject = {};

        for (const key of keys) {
          const roll: number = random();

          written[key] =
            roll < 0.05
              ? (undefined as unknown as JSONValue)
              : roll < 0.08
                ? ((() => {
                    return "a function";
                  }) as unknown as JSONValue)
                : row[key] ?? `value of ${key}`;
        }

        previous = keys;
        rows.push(written);
      }

      expectSentAsJsonEachRow(rows);
    }
  });

  test("a row that writes a key the names do not list: null, so the rows go as JSONEachRow", () => {
    for (const at of [0, 17, 99]) {
      const rows: Array<JSONObject> = builderRows(25, 100);
      rows[at] = { ...rows[at]!, notAColumn: "extra" };

      expect(
        JsonCompactEachRowBody.encodeUnderNames(
          rows,
          MODEL_COLUMNS,
          everyColumnMayBeNull,
        ),
      ).toBeNull();
    }

    // Unless JSON.stringify does not write it either.
    const rows: Array<JSONObject> = builderRows(26, 10);
    rows[4] = {
      ...rows[4]!,
      notAColumn: undefined as unknown as JSONValue,
    };
    expectSentAsJsonEachRow(rows);
  });

  test("a column a row leaves out where a null is not the same: null; a row that writes it, even as a null, is taken", () => {
    const traceIdNotNull: (column: string) => boolean = (
      column: string,
    ): boolean => {
      return column !== "traceId";
    };
    const encodeRows: (
      rows: Array<JSONObject>,
    ) => JsonCompactEachRowLines | null = (
      rows: Array<JSONObject>,
    ): JsonCompactEachRowLines | null => {
      return JsonCompactEachRowBody.encodeUnderNames(
        rows,
        MODEL_COLUMNS,
        traceIdNotNull,
      );
    };

    // Every row writes traceId, a null or an id.
    const rows: Array<JSONObject> = builderRows(27, 50);
    expect(
      rows.some((row: JSONObject) => {
        return row["traceId"] === null;
      }),
    ).toBe(true);
    expect(readUnderNames(encodeRows(rows)!).rows).toEqual(
      rows.map((row: JSONObject) => {
        return sentAsJsonEachRow(row, MODEL_COLUMNS);
      }),
    );

    // One row leaves it out, or writes nothing JSON.stringify writes.
    for (const at of [0, 25, 49]) {
      const leftOut: Array<JSONObject> = builderRows(27, 50);
      const withoutTraceId: JSONObject = { ...leftOut[at]! };
      delete withoutTraceId["traceId"];
      leftOut[at] = withoutTraceId;
      expect(encodeRows(leftOut)).toBeNull();

      const unwritten: Array<JSONObject> = builderRows(27, 50);
      unwritten[at] = {
        ...unwritten[at]!,
        traceId: undefined as unknown as JSONValue,
      };
      expect(encodeRows(unwritten)).toBeNull();
    }
  });

  test("a row JSON.stringify writes some other way: null", () => {
    for (const odd of [
      {
        toJSON: (): JSONObject => {
          return { _id: "by toJSON" };
        },
      },
      ["an", "array"],
      null,
      "text",
      5,
    ]) {
      const rows: Array<JSONObject> = builderRows(28, 5);
      rows[2] = odd as unknown as JSONObject;

      expect(
        JsonCompactEachRowBody.encodeUnderNames(
          rows,
          MODEL_COLUMNS,
          everyColumnMayBeNull,
        ),
      ).toBeNull();
    }
  });

  test("names listed twice are no names line ClickHouse reads: null", () => {
    expect(
      JsonCompactEachRowBody.encodeUnderNames(
        builderRows(29, 3),
        [...MODEL_COLUMNS, "body"],
        everyColumnMayBeNull,
      ),
    ).toBeNull();
  });

  test("rows of a class, with no prototype, or with a key added to Object.prototype: their own enumerable keys", () => {
    class Row {
      public body: string;
      public severityNumber: number;

      public constructor(index: number) {
        this.body = `row ${index}`;
        this.severityNumber = index;
      }
    }

    (Row.prototype as unknown as JSONObject)["projectId"] = "inherited";

    const bare: JSONObject = Object.create(null) as JSONObject;
    bare["severityNumber"] = 3;
    bare["body"] = "bare";

    const batches: Array<Array<JSONObject>> = [
      [new Row(1), new Row(2)] as unknown as Array<JSONObject>,
      [bare, { body: "plain", severityNumber: 4 }, bare],
      [
        { severityNumber: 5, body: "plain" },
        new Row(6) as unknown as JSONObject,
        bare,
      ],
    ];

    for (const rows of batches) {
      expectSentAsJsonEachRow(rows);
    }

    const plain: Array<JSONObject> = builderRows(30, 40);
    const unpolluted: Buffer = Buffer.concat(underModelNames(plain).chunks);

    Object.defineProperty(Object.prototype, "polluted", {
      value: "from the prototype",
      enumerable: true,
      writable: true,
      configurable: true,
    });

    try {
      expect(
        Buffer.concat(underModelNames(plain).chunks).equals(unpolluted),
      ).toBe(true);
    } finally {
      delete (Object.prototype as unknown as JSONObject)["polluted"];
    }
  });

  test("a key named __proto__ is a column when the names list it", () => {
    const withProtoKey: JSONObject = { body: "x" };
    Object.defineProperty(withProtoKey, "__proto__", {
      value: "kept",
      enumerable: true,
      writable: true,
      configurable: true,
    });

    expect(
      JsonCompactEachRowBody.encodeUnderNames(
        [withProtoKey],
        MODEL_COLUMNS,
        everyColumnMayBeNull,
      ),
    ).toBeNull();

    const lines: JsonCompactEachRowLines =
      JsonCompactEachRowBody.encodeUnderNames(
        [withProtoKey, { body: "y" }],
        ["__proto__", "body"],
        everyColumnMayBeNull,
      )!;
    const read: ReadBack = readUnderNames(lines);

    expect(read.columns).toEqual(["__proto__", "body"]);
    expect(
      read.rows.map((row: JSONObject) => {
        return Object.getOwnPropertyDescriptor(row, "__proto__")?.value;
      }),
    ).toEqual(["kept", null]);
  });

  test("pieces end where a row ends, are cut once they reach the size, and are counted", () => {
    const rows: Array<JSONObject> = [
      ...builderRows(31, 300),
      ...otherBuilderRows(32, 300),
    ];
    const lines: JsonCompactEachRowLines =
      JsonCompactEachRowBody.encodeUnderNames(
        rows,
        MODEL_COLUMNS,
        everyColumnMayBeNull,
        1024,
      )!;

    expect(lines.chunks.length).toBeGreaterThan(10);
    expect(lines.byteLength).toBe(
      lines.chunks.reduce((total: number, chunk: Buffer) => {
        return total + chunk.byteLength;
      }, 0),
    );

    for (const chunk of lines.chunks) {
      expect(chunk[chunk.byteLength - 1]).toBe(0x0a);
    }

    expect(JsonEachRowBody.arrayLineEnds(lines.chunks)).toHaveLength(
      rows.length,
    );
    expect(JsonEachRowBody.arrayLineEnds([lines.names])).toHaveLength(1);
  });

  test("no rows: the names line alone; a row JSON.stringify cannot write throws", () => {
    const empty: JsonCompactEachRowLines =
      JsonCompactEachRowBody.encodeUnderNames(
        [],
        MODEL_COLUMNS,
        everyColumnMayBeNull,
      )!;

    expect(empty.names.toString("utf-8")).toBe(MODEL_NAMES_LINE);
    expect(empty.chunks).toEqual([]);
    expect(empty.rowCount).toBe(0);
    expect(empty.byteLength).toBe(0);

    expect(() => {
      JsonCompactEachRowBody.encodeUnderNames(
        [{ body: BigInt(1) as unknown as number }],
        MODEL_COLUMNS,
        everyColumnMayBeNull,
      );
    }).toThrow(TypeError);
  });

  test("compact lines are told from JSONEachRow lines by their names line", () => {
    expect(isJsonCompactEachRowLines(underModelNames(builderRows(33, 2)))).toBe(
      true,
    );
    expect(
      isJsonCompactEachRowLines(JsonEachRowBody.toLines(builderRows(33, 2))),
    ).toBe(false);
  });
});

describe("JsonCompactEachRowBody.decode: compact lines back into rows", () => {
  // The body cut into pieces of random sizes: lines across piece boundaries.
  function recut(body: Buffer, seed: number): Array<Buffer> {
    const random: SeededRandom = seededRandom(seed);
    const pieces: Array<Buffer> = [];
    let start: number = 0;

    while (start < body.byteLength) {
      const size: number = 1 + random(300);
      pieces.push(body.subarray(start, start + size));
      start += size;
    }

    return pieces;
  }

  test("the rows read back, a null in each column a row left out, wherever the pieces are cut", () => {
    const rows: Array<JSONObject> = [
      ...builderRows(34, 200),
      ...otherBuilderRows(35, 200),
    ];
    const encoded: JsonCompactEachRowLines = underModelNames(rows);
    const expected: Array<JSONObject> = readUnderNames(encoded).rows;

    for (const seed of [1, 2, 3]) {
      const decoded: Array<JSONObject> = JsonCompactEachRowBody.decode({
        ...encoded,
        chunks: recut(Buffer.concat(encoded.chunks), seed),
      });

      expect(decoded).toEqual(expected);
      expect(decoded).toEqual(
        rows.map((row: JSONObject) => {
          return sentAsJsonEachRow(row, MODEL_COLUMNS);
        }),
      );
    }

    expect(
      JsonCompactEachRowBody.decode({ ...encoded, chunks: [], rowCount: 0 }),
    ).toEqual([]);
  });

  test("a column named __proto__ comes back as a key of the row", () => {
    const decoded: Array<JSONObject> = JsonCompactEachRowBody.decode({
      names: Buffer.from('["__proto__","a"]\n'),
      chunks: [Buffer.from('["kept",1]\n')],
      rowCount: 1,
      byteLength: 11,
    });

    expect(Object.getPrototypeOf(decoded[0]!)).toBe(Object.prototype);
    expect(
      Object.getOwnPropertyDescriptor(decoded[0]!, "__proto__")?.value,
    ).toBe("kept");
  });

  test("a row with more or fewer values than the names line has columns throws", () => {
    for (const row of ["[1]\n", "[1,2,3]\n", '{"a":1}\n']) {
      expect(() => {
        JsonCompactEachRowBody.decode({
          names: Buffer.from('["a","b"]\n'),
          chunks: [Buffer.from("[1,2]\n" + row)],
          rowCount: 2,
          byteLength: 6 + row.length,
        });
      }).toThrow("Row 2 does not hold one value for each of the 2 columns");
    }
  });
});
