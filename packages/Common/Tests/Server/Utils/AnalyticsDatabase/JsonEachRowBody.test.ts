import JsonEachRowBody, {
  JSON_EACH_ROW_CHUNK_CHARS,
  JsonEachRowLines,
} from "../../../../Server/Utils/AnalyticsDatabase/JsonEachRowBody";
import JsonCompactEachRowBody from "../../../../Server/Utils/AnalyticsDatabase/JsonCompactEachRowBody";
import { JSONObject } from "../../../../Types/JSON";
import { NodeValuesEncoder } from "@clickhouse/client/dist/utils/encoder";
import { Readable } from "stream";
import { describe, expect, test } from "@jest/globals";
import { seededRandom } from "../../../Helpers/SeededRandom";

/*
 * ---------------------------------------------------------------------------
 * THE INSERT BODY IS THE CLIENT'S OWN, BYTE FOR BYTE (#6086).
 *
 * AnalyticsDatabaseService.insertJsonRows used to hand @clickhouse/client
 * the rows and let it write `JSON.stringify(row) + "\n"` for each and join
 * them into one string. It now writes the same bytes in 32 KB pieces
 * (JsonEachRowBody), and sends them through exec() (see
 * AnalyticsExecuteReleasesConnection for the request itself). Here the
 * pieces are held to the client's own NodeValuesEncoder over rows of every
 * kind - unicode, astral characters, lone surrogates, escapes, rows longer
 * than a piece, keys named __proto__ - and the piece boundaries never split
 * a row.
 * ---------------------------------------------------------------------------
 */

const clientEncoder: NodeValuesEncoder = new NodeValuesEncoder();

// The bytes the client sends for `rows` in JSONEachRow.
function clientBody(rows: Array<JSONObject>): Buffer {
  return Buffer.from(
    clientEncoder.encodeValues(rows, "JSONEachRow") as string,
    "utf-8",
  );
}

const TEXTS: Array<string> = [
  "",
  "plain",
  "naïve café",
  "日本語のログ",
  "🚀 launch",
  // The line and paragraph separators (written so: a formatter unescapes them).
  `${String.fromCharCode(0x2028)} and ${String.fromCharCode(0x2029)}`,
  'quotes " and \\ backslashes',
  "line\nbreak\ttab\u0000nul",
  "\ud800 lone high surrogate",
  "lone low \udc00",
  "x".repeat(5000),
];

function randomRow(random: () => number, index: number): JSONObject {
  const text: () => string = (): string => {
    return TEXTS[Math.floor(random() * TEXTS.length)]!;
  };
  const row: JSONObject = {
    _id: `019a1f2e-1b40-7000-8000-${index.toString(16).padStart(12, "0")}`,
    projectId: "6f0d8bb1-6c55-4a39-a0a9-6b0a4a4e5a10",
    time: "2026-10-17 10:11:12.345678901",
    timeUnixNano: "1792231872345678901",
    severityNumber: Math.floor(random() * 24),
    body: text(),
    attributes: {
      "resource.service.name": text(),
      "http.status_code": random() < 0.5 ? 200 : "500",
      ratio: random(),
      list: [text(), 1, true, null],
      nested: { deeper: text() },
    },
    attributeKeys: ["resource.service.name", "http.status_code", "ratio"],
    isRoot: random() < 0.5,
    nothing: null,
  };

  if (random() < 0.1) {
    // A sender's own key, kept as a key (Common/Utils/LookupTable).
    Object.defineProperty(row["attributes"], "__proto__", {
      value: "kept",
      enumerable: true,
      writable: true,
      configurable: true,
    });
  }

  if (random() < 0.05) {
    // Huge: one row past a whole piece.
    row["body"] = "y".repeat(JSON_EACH_ROW_CHUNK_CHARS * 2);
  }

  return row;
}

describe("JsonEachRowBody.encode writes what the ClickHouse client writes", () => {
  test("2,000 rows of every kind, in pieces that join to the client's body", () => {
    const random: () => number = seededRandom(6086);
    const rows: Array<JSONObject> = [];

    for (let i: number = 0; i < 2000; i++) {
      rows.push(randomRow(random, i));
    }

    const chunks: Array<Buffer> = JsonEachRowBody.encode(rows);

    expect(Buffer.concat(chunks).equals(clientBody(rows))).toBe(true);
    expect(chunks.length).toBeGreaterThan(10);
  });

  test("a piece ends only where a row ends, and is cut once it reaches the size", () => {
    const random: () => number = seededRandom(7);
    const rows: Array<JSONObject> = [];

    for (let i: number = 0; i < 500; i++) {
      rows.push(randomRow(random, i));
    }

    const chunks: Array<Buffer> = JsonEachRowBody.encode(rows, 4096);

    for (const chunk of chunks) {
      expect(chunk[chunk.length - 1]).toBe(0x0a);
      // Every line of a piece is a whole row.
      for (const line of chunk.toString("utf-8").slice(0, -1).split("\n")) {
        expect(() => {
          return JSON.parse(line);
        }).not.toThrow();
      }
    }

    // All but the last reached the size; the last holds what was left.
    for (const chunk of chunks.slice(0, -1)) {
      expect(chunk.toString("utf-8").length).toBeGreaterThanOrEqual(4096);
    }

    expect(Buffer.concat(chunks).equals(clientBody(rows))).toBe(true);
  });

  test("no rows, one row, and rows exactly at the piece size", () => {
    expect(JsonEachRowBody.encode([])).toEqual([]);

    const one: Array<JSONObject> = [{ a: 1 }];
    expect(Buffer.concat(JsonEachRowBody.encode(one)).toString()).toBe(
      '{"a":1}\n',
    );

    // Each row and its line break exactly 8 characters.
    const exact: Array<JSONObject> = [{ a: 1 }, { b: 2 }, { c: 3 }];
    const chunks: Array<Buffer> = JsonEachRowBody.encode(exact, 8);
    expect(
      chunks.map((chunk: Buffer) => {
        return chunk.toString();
      }),
    ).toEqual(['{"a":1}\n', '{"b":2}\n', '{"c":3}\n']);
  });

  test("a row the client could not write fails the same way, before any piece is sent", () => {
    const rows: Array<JSONObject> = [
      { a: 1 },
      { big: BigInt(1) as unknown as number },
    ];

    let clientError: Error | null = null;
    try {
      clientBody(rows);
    } catch (error) {
      clientError = error as Error;
    }

    expect(clientError).toBeInstanceOf(TypeError);
    expect(() => {
      return JsonEachRowBody.encode(rows);
    }).toThrow(clientError!.message);
  });
});

describe("JsonEachRowBody.toStream and drain", () => {
  test("the stream gives the pieces, in order, as bytes", async () => {
    const chunks: Array<Buffer> = [
      Buffer.from('{"a":1}\n'),
      Buffer.from('{"b":"日本"}\n'),
    ];
    const received: Array<Buffer> = [];

    for await (const piece of JsonEachRowBody.toStream(chunks)) {
      received.push(piece as Buffer);
    }

    expect(Buffer.concat(received).toString()).toBe('{"a":1}\n{"b":"日本"}\n');
  });

  test("drain reads a response to its end, and fails with it", async () => {
    let ended: boolean = false;
    const response: Readable = Readable.from(["a", "b"]);
    response.on("end", () => {
      ended = true;
    });

    await JsonEachRowBody.drain(response);
    expect(ended).toBe(true);

    const failing: Readable = new Readable({
      read(): void {
        this.destroy(new Error("socket hang up"));
      },
    });

    await expect(JsonEachRowBody.drain(failing)).rejects.toThrow(
      "socket hang up",
    );
  });
});

/*
 * ---------------------------------------------------------------------------
 * THE LINES A WORKER POSTS ARE THE BODY CLICKHOUSE GETS (#12220).
 *
 * A worker posts its rows to the telemetry-writer tier as the lines encode
 * writes (toLines), cut between rows where a post must be split
 * (objectLineEnds, slice); the writer reads their framing alone (readLines)
 * and inserts them as they came. Before, the writer parsed every row of a
 * JSON envelope and encode wrote it again: the same bytes, because a line
 * encode writes, parsed and written again, is that line - checked here over
 * rows of every kind, so the two paths send ClickHouse the same body.
 * ---------------------------------------------------------------------------
 */

function randomRows(seed: number, count: number): Array<JSONObject> {
  const random: () => number = seededRandom(seed);
  const rows: Array<JSONObject> = [];

  for (let i: number = 0; i < count; i++) {
    rows.push(randomRow(random, i));
  }

  return rows;
}

// The body cut into pieces of random sizes: lines across piece boundaries.
function recut(body: Buffer, seed: number): Array<Buffer> {
  const random: () => number = seededRandom(seed);
  const pieces: Array<Buffer> = [];
  let start: number = 0;

  while (start < body.byteLength) {
    const size: number = 1 + Math.floor(random() * 300);
    pieces.push(body.subarray(start, Math.min(body.byteLength, start + size)));
    start += size;
  }

  return pieces;
}

// Where each line of a body ends, the slow way.
function expectedLineEnds(body: Buffer): Array<number> {
  const ends: Array<number> = [];

  for (let i: number = 0; i < body.byteLength; i++) {
    if (body[i] === 0x0a) {
      ends.push(i + 1);
    }
  }

  return ends;
}

// Rows whose JSON.stringify a parse could change, if any could.
function awkwardRows(): Array<JSONObject> {
  const protoKey: JSONObject = {};
  Object.defineProperty(protoKey, "__proto__", {
    value: { nested: "kept" },
    enumerable: true,
    writable: true,
    configurable: true,
  });

  return [
    // Integer-like keys come first, in order, written and parsed alike.
    { b: 1, 10: "ten", 2: "two", a: 2, "-1": "minus", "01": "zero-one" },
    { zero: -0, big: 1e21, max: Number.MAX_VALUE, tiny: 5e-324 },
    { pi: Math.PI, third: 1 / 3, sum: 0.1 + 0.2, exp: 1.5e-7 },
    { when: new Date("2026-12-03T10:11:12.345Z") } as unknown as JSONObject,
    {
      custom: {
        toJSON: (): JSONObject => {
          return { written: "by toJSON" };
        },
      },
    } as unknown as JSONObject,
    { gone: undefined, fn: (): void => {}, kept: 1 } as unknown as JSONObject,
    {
      arr: [undefined, (): void => {}, NaN, Infinity],
    } as unknown as JSONObject,
    protoKey,
    {
      // A pair, and each half alone.
      surrogates: `${String.fromCharCode(0xd800, 0xdc00)} ${String.fromCharCode(0xd800)} ${String.fromCharCode(0xdfff)}`,
      controls: `${String.fromCharCode(0x01)}${String.fromCharCode(0x1f)}${String.fromCharCode(0x7f)}`,
    },
    {
      escapes: '"\\/\b\f\n\r\t',
      // The line and paragraph separators (written so: a formatter unescapes them).
      separators: `${String.fromCharCode(0x2028)}${String.fromCharCode(0x2029)}`,
    },
    { deep: { a: [{ b: [{ c: { d: [[[]]] } }] }] }, empty: {} },
    {},
  ];
}

describe("JsonEachRowBody lines: what a worker posts, and the writer hands on", () => {
  test("toLines is encode, counted: its rows and its bytes", () => {
    const rows: Array<JSONObject> = randomRows(12220, 400);
    const lines: JsonEachRowLines = JsonEachRowBody.toLines(rows);

    expect(lines.rowCount).toBe(400);
    expect(Buffer.concat(lines.chunks).equals(clientBody(rows))).toBe(true);
    expect(lines.byteLength).toBe(clientBody(rows).byteLength);
    expect(JsonEachRowBody.toLines([])).toEqual({
      chunks: [],
      rowCount: 0,
      byteLength: 0,
    });
  });

  test("a line encode writes, parsed and written again, is that line: the writer's old parse changed no byte", () => {
    const rows: Array<JSONObject> = [...awkwardRows(), ...randomRows(2, 1000)];
    const body: Buffer = Buffer.concat(JsonEachRowBody.encode(rows));
    const lines: Array<string> = body.toString("utf-8").split("\n");

    expect(lines.pop()).toBe("");
    expect(lines).toHaveLength(rows.length);

    for (const line of lines) {
      expect(JSON.stringify(JSON.parse(line))).toBe(line);
    }

    // So: the old writer's rows, written again, are the worker's lines.
    const parsed: Array<JSONObject> = lines.map((line: string) => {
      return JSON.parse(line) as JSONObject;
    });
    expect(Buffer.concat(JsonEachRowBody.encode(parsed)).equals(body)).toBe(
      true,
    );
  });

  test("objectLineEnds finds every line's end, wherever the pieces are cut", () => {
    const rows: Array<JSONObject> = [...awkwardRows(), ...randomRows(3, 300)];
    const chunks: Array<Buffer> = JsonEachRowBody.encode(rows, 4096);
    const body: Buffer = Buffer.concat(chunks);
    const expected: Array<number> = expectedLineEnds(body);

    expect(expected).toHaveLength(rows.length);
    expect(JsonEachRowBody.objectLineEnds(chunks)).toEqual(expected);

    for (const seed of [1, 2, 3, 4, 5]) {
      expect(JsonEachRowBody.objectLineEnds(recut(body, seed))).toEqual(
        expected,
      );
    }

    // Pieces of one byte, and empty ones between them.
    const bytes: Array<Buffer> = [];
    for (let i: number = 0; i < 2000; i++) {
      bytes.push(body.subarray(i, i + 1), Buffer.alloc(0));
    }
    const firstBytes: Buffer = Buffer.concat(bytes);
    const lastLineEnd: number = firstBytes.lastIndexOf(0x0a) + 1;
    expect(
      JsonEachRowBody.objectLineEnds(bytes.slice(0, lastLineEnd * 2)),
    ).toEqual(expectedLineEnds(firstBytes.subarray(0, lastLineEnd)));

    expect(JsonEachRowBody.objectLineEnds([])).toEqual([]);
  });

  test("objectLineEnds is null when a line is not one JSON object, so the worker posts the envelope instead", () => {
    const refused: Array<Array<string>> = [
      ["5\n"],
      ['"text"\n'],
      ["[1,2]\n"],
      ["null\n"],
      ['{"a":1}\n', "\n"],
      ['{"a":1}\n\n{"b":2}\n'],
      ['{"a":1}'],
      ['{"a":1}\n{"b":2}'],
      ['{"a":1}\r\n'],
      [' {"a":1}\n'],
      ['{"a":1} \n'],
      ['{"a":1}\n', "[", "]\n"],
      ['{"a":1', "\n"],
      ["{", "\n"],
    ];

    for (const pieces of refused) {
      expect(
        JsonEachRowBody.objectLineEnds(
          pieces.map((piece: string) => {
            return Buffer.from(piece);
          }),
        ),
      ).toBeNull();
    }

    expect(
      JsonEachRowBody.objectLineEnds([
        Buffer.from('{"a":1'),
        Buffer.from("}"),
        Buffer.from("\n{"),
        Buffer.from("}\n"),
      ]),
    ).toEqual([8, 11]);
  });

  test("slice gives bytes start to end as views of the pieces, nothing copied", () => {
    const rows: Array<JSONObject> = randomRows(4, 200);
    const chunks: Array<Buffer> = JsonEachRowBody.encode(rows, 2048);
    const body: Buffer = Buffer.concat(chunks);
    const random: () => number = seededRandom(44);

    for (let i: number = 0; i < 200; i++) {
      const start: number = Math.floor(random() * body.byteLength);
      const end: number =
        start + Math.floor(random() * (body.byteLength - start + 1));
      const views: Array<Buffer> = JsonEachRowBody.slice(chunks, start, end);

      expect(Buffer.concat(views).equals(body.subarray(start, end))).toBe(true);

      for (const view of views) {
        expect(
          chunks.some((chunk: Buffer) => {
            return chunk.buffer === view.buffer;
          }),
        ).toBe(true);
      }
    }

    expect(JsonEachRowBody.slice(chunks, 0, 0)).toEqual([]);
    expect(
      Buffer.concat(JsonEachRowBody.slice(chunks, 0, body.byteLength)).equals(
        body,
      ),
    ).toBe(true);
  });

  test("readLines takes what encode writes, as a view of the bytes it was handed", () => {
    const rows: Array<JSONObject> = [...awkwardRows(), ...randomRows(5, 300)];
    const body: Buffer = Buffer.concat(JsonEachRowBody.encode(rows));
    const posted: Buffer = Buffer.concat([Buffer.from("header\n"), body]);
    const view: Buffer = posted.subarray("header\n".length);

    const lines: JsonEachRowLines | { error: string } =
      JsonEachRowBody.readLines(view, rows.length);

    if ("error" in lines) {
      throw new Error(lines.error);
    }

    expect(lines.rowCount).toBe(rows.length);
    expect(lines.byteLength).toBe(body.byteLength);
    expect(lines.chunks).toHaveLength(1);
    expect(lines.chunks[0]!.buffer).toBe(posted.buffer);
    expect(Buffer.concat(lines.chunks).equals(body)).toBe(true);

    expect(JsonEachRowBody.readLines(Buffer.alloc(0), 0)).toEqual({
      chunks: [],
      rowCount: 0,
      byteLength: 0,
    });
  });

  test("readLines refuses a count that is not the lines', and a line that is not one JSON object", () => {
    const two: Buffer = Buffer.from('{"a":1}\n{"b":2}\n');

    expect(JsonEachRowBody.readLines(two, 3)).toEqual({
      error: "The body holds 2 rows; its header counts 3.",
    });
    expect(JsonEachRowBody.readLines(two, 1)).toEqual({
      error: "The body holds more rows than the 1 its header counts.",
    });
    expect(JsonEachRowBody.readLines(Buffer.alloc(0), 1)).toEqual({
      error: "The body holds 0 rows; its header counts 1.",
    });
    expect(
      JsonEachRowBody.readLines(Buffer.from('{"a":1}\n{"b":2}'), 2),
    ).toEqual({ error: "Row 2 does not end in a line feed." });

    for (const body of [
      '{"a":1}\n\n',
      '{"a":1}\n5\n',
      '{"a":1}\n[1]\n',
      '{"a":1}\n{"b":2}\r\n',
      '{"a":1}\n {"b":2}\n',
    ]) {
      expect(JsonEachRowBody.readLines(Buffer.from(body), 2)).toEqual({
        error: "Row 2 is not a JSON object on a line of its own.",
      });
    }
  });

  /*
   * A JSONCompactEachRowWithNames body's lines are each one JSON array: the
   * line naming the columns, then each row's values (#12225). A worker cuts
   * its compact rows where JSONEachRow rows are cut, and the writer reads
   * their framing the same way, by brackets instead of braces.
   */
  test("arrayLineEnds finds every line of a compact body, wherever the pieces are cut, and no line of another kind", () => {
    const rows: Array<JSONObject> = [...awkwardRows(), ...randomRows(7, 300)];
    const compact: Array<Buffer> | null = JsonCompactEachRowBody.encode(
      rows,
      () => {
        return true;
      },
      4096,
    );

    expect(compact).not.toBeNull();

    const body: Buffer = Buffer.concat(compact!);
    const expected: Array<number> = expectedLineEnds(body);

    // The names line, then a line a row.
    expect(expected).toHaveLength(rows.length + 1);
    expect(JsonEachRowBody.arrayLineEnds(compact!)).toEqual(expected);

    for (const seed of [1, 2, 3, 4, 5]) {
      expect(JsonEachRowBody.arrayLineEnds(recut(body, seed))).toEqual(
        expected,
      );
    }

    // Each kind of body is only its own kind.
    expect(JsonEachRowBody.objectLineEnds(compact!)).toBeNull();
    expect(
      JsonEachRowBody.arrayLineEnds(JsonEachRowBody.encode(rows)),
    ).toBeNull();

    for (const pieces of [
      ['{"a":1}\n'],
      ["[1]\n", "{}\n"],
      ["[1]"],
      ["[1]\n\n"],
      ["[1] \n"],
      [" [1]\n"],
      ["[1", "\n"],
      ["[1]\r\n"],
    ]) {
      expect(
        JsonEachRowBody.arrayLineEnds(
          pieces.map((piece: string) => {
            return Buffer.from(piece);
          }),
        ),
      ).toBeNull();
    }

    expect(
      JsonEachRowBody.arrayLineEnds([
        Buffer.from('["a"'),
        Buffer.from("]"),
        Buffer.from("\n["),
        Buffer.from("1]\n"),
      ]),
    ).toEqual([6, 10]);
  });

  test("readLines reads a compact body's rows as arrays, and refuses what is not one there", () => {
    const rows: Array<JSONObject> = randomRows(8, 200);
    const compact: Buffer = Buffer.concat(
      JsonCompactEachRowBody.encode(rows, () => {
        return true;
      })!,
    );
    const namesEnd: number = compact.indexOf(0x0a) + 1;
    const body: Buffer = compact.subarray(namesEnd);

    const lines: JsonEachRowLines | { error: string } =
      JsonEachRowBody.readLines(body, rows.length, "array");

    if ("error" in lines) {
      throw new Error(lines.error);
    }

    expect(lines.rowCount).toBe(rows.length);
    expect(lines.byteLength).toBe(body.byteLength);
    expect(lines.chunks[0]!.buffer).toBe(compact.buffer);

    // A JSONEachRow line is no compact row, and a compact row no JSONEachRow line.
    expect(
      JsonEachRowBody.readLines(Buffer.from('[1]\n{"b":2}\n'), 2, "array"),
    ).toEqual({ error: "Row 2 is not a JSON array on a line of its own." });
    expect(JsonEachRowBody.readLines(Buffer.from("[1]\n[2]\n"), 2)).toEqual({
      error: "Row 1 is not a JSON object on a line of its own.",
    });
    expect(
      JsonEachRowBody.readLines(Buffer.from("[1]\n[2]\n"), 3, "array"),
    ).toEqual({ error: "The body holds 2 rows; its header counts 3." });
    expect(
      JsonEachRowBody.readLines(Buffer.from("[1]\n[2]"), 2, "array"),
    ).toEqual({ error: "Row 2 does not end in a line feed." });
  });

  test("decode gives the rows back, as the writer would have parsed them", () => {
    const rows: Array<JSONObject> = [...awkwardRows(), ...randomRows(6, 300)];
    const encoded: JsonEachRowLines = JsonEachRowBody.toLines(rows);
    const lines: JsonEachRowLines = {
      ...encoded,
      chunks: recut(Buffer.concat(encoded.chunks), 66),
    };

    const decoded: Array<JSONObject> = JsonEachRowBody.decode(lines);

    expect(decoded).toHaveLength(rows.length);
    expect(decoded).toEqual(
      rows.map((row: JSONObject) => {
        return JSON.parse(JSON.stringify(row)) as JSONObject;
      }),
    );
    expect(
      Buffer.concat(JsonEachRowBody.encode(decoded)).equals(
        Buffer.concat(lines.chunks),
      ),
    ).toBe(true);
    expect(
      JsonEachRowBody.decode({ chunks: [], rowCount: 0, byteLength: 0 }),
    ).toEqual([]);
  });
});
