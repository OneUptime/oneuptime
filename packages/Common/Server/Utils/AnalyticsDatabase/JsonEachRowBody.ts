import { JSONObject } from "../../../Types/JSON";
import { Readable, Stream } from "stream";

/*
 * ---------------------------------------------------------------------------
 * THE BODY OF A JSONEachRow INSERT, WITHOUT ONE STRING OF EVERY ROW.
 *
 * Handed an array of rows, @clickhouse/client writes the insert body as
 * `rows.map((row) => JSON.stringify(row) + "\n").join("")`: an array of one
 * string per row, then one string of them all - several megabytes for a
 * fan-in batch, allocated where only a full garbage collection frees it,
 * and stored two bytes a character when a single row holds a character past
 * Latin-1 - which the gzip stream then copies into a Buffer. Under OTLP load
 * those two strings were 19% of everything the App allocated (#6086).
 *
 * These are the same bytes - each row's JSON.stringify and a line break, in
 * order - written in 32 KB pieces straight into Buffers: nothing large left
 * on the heap, the same CPU for rows of plain ASCII, and a quarter to a half
 * less when a batch carries characters past Latin-1. A row that cannot be
 * written (a BigInt, a cycle) still throws before any request is made.
 * ---------------------------------------------------------------------------
 */

// Characters per piece: small enough for a young-generation string.
export const JSON_EACH_ROW_CHUNK_CHARS: number = 32 * 1024;

/*
 * Rows written as JSONEachRow lines: the pieces of the body, how many rows
 * they hold, and how many bytes. What a worker posts to the telemetry-writer
 * tier as NDJSON, which the writer inserts as it came, no row parsed and
 * written again (#12220).
 */
export interface JsonEachRowLines {
  chunks: Array<Buffer>;
  rowCount: number;
  byteLength: number;
  /*
   * None: JSONEachRow rows name their own columns. Lines that come with a
   * line naming their columns are JsonCompactEachRowLines (#12225), which
   * this type does not take.
   */
  names?: undefined;
}

/*
 * What a line holds: a JSON object, as JSONEachRow's rows do, or a JSON
 * array, as JSONCompactEachRowWithNames' rows and the line naming their
 * columns do (#12225).
 */
export type JsonLineShape = "object" | "array";

const LINE_FEED: number = 0x0a;
const OPEN_BRACE: number = 0x7b;
const CLOSE_BRACE: number = 0x7d;
const OPEN_BRACKET: number = 0x5b;
const CLOSE_BRACKET: number = 0x5d;

function openingByte(shape: JsonLineShape): number {
  return shape === "array" ? OPEN_BRACKET : OPEN_BRACE;
}

function closingByte(shape: JsonLineShape): number {
  return shape === "array" ? CLOSE_BRACKET : CLOSE_BRACE;
}

export default class JsonEachRowBody {
  // The body, in pieces, exactly as the client's own encoder writes it.
  public static encode(
    rows: ReadonlyArray<JSONObject>,
    chunkChars: number = JSON_EACH_ROW_CHUNK_CHARS,
  ): Array<Buffer> {
    const chunks: Array<Buffer> = [];
    let chunk: string = "";

    for (const row of rows) {
      chunk += JSON.stringify(row) + "\n";

      if (chunk.length >= chunkChars) {
        chunks.push(Buffer.from(chunk, "utf-8"));
        chunk = "";
      }
    }

    if (chunk.length > 0) {
      chunks.push(Buffer.from(chunk, "utf-8"));
    }

    return chunks;
  }

  // The rows as their lines: encode's pieces, counted.
  public static toLines(rows: ReadonlyArray<JSONObject>): JsonEachRowLines {
    const chunks: Array<Buffer> = JsonEachRowBody.encode(rows);
    let byteLength: number = 0;

    for (const chunk of chunks) {
      byteLength += chunk.byteLength;
    }

    return { chunks: chunks, rowCount: rows.length, byteLength: byteLength };
  }

  /*
   * Where each line ends, over all the pieces - the offset just past its
   * line feed - or null when a line is not one JSON object as readLines
   * takes it: opening with "{", closing with "}" just before its line feed,
   * the last line too. JSON.stringify writes a line feed inside a string as
   * "\n", so the only line feeds in a body are the ones that end its rows;
   * and in UTF-8 no byte of a character past ASCII is one.
   */
  public static objectLineEnds(
    chunks: ReadonlyArray<Buffer>,
  ): Array<number> | null {
    return JsonEachRowBody.lineEnds(chunks, "object");
  }

  /*
   * The same, for lines that each hold one JSON array, opening with "[" and
   * closing with "]": a JSONCompactEachRowWithNames body's rows, and the
   * line naming their columns (#12225).
   */
  public static arrayLineEnds(
    chunks: ReadonlyArray<Buffer>,
  ): Array<number> | null {
    return JsonEachRowBody.lineEnds(chunks, "array");
  }

  private static lineEnds(
    chunks: ReadonlyArray<Buffer>,
    shape: JsonLineShape,
  ): Array<number> | null {
    const opening: number = openingByte(shape);
    const closingExpected: number = closingByte(shape);
    const ends: Array<number> = [];
    let offset: number = 0;
    let atLineStart: boolean = true;
    let lastByte: number = LINE_FEED;

    for (const chunk of chunks) {
      if (chunk.byteLength === 0) {
        continue;
      }

      if (atLineStart && chunk[0] !== opening) {
        return null;
      }

      let index: number = chunk.indexOf(LINE_FEED);

      while (index !== -1) {
        const closing: number = index > 0 ? chunk[index - 1]! : lastByte;

        if (closing !== closingExpected) {
          return null;
        }

        if (index + 1 < chunk.byteLength && chunk[index + 1] !== opening) {
          return null;
        }

        ends.push(offset + index + 1);
        index = chunk.indexOf(LINE_FEED, index + 1);
      }

      lastByte = chunk[chunk.byteLength - 1]!;
      atLineStart = lastByte === LINE_FEED;
      offset += chunk.byteLength;
    }

    return atLineStart ? ends : null;
  }

  // Bytes `start` to `end` of the pieces, as views of them: nothing copied.
  public static slice(
    chunks: ReadonlyArray<Buffer>,
    start: number,
    end: number,
  ): Array<Buffer> {
    const views: Array<Buffer> = [];
    let offset: number = 0;

    for (const chunk of chunks) {
      const chunkStart: number = offset;
      const chunkEnd: number = offset + chunk.byteLength;

      offset = chunkEnd;

      if (chunkEnd <= start) {
        continue;
      }

      if (chunkStart >= end) {
        break;
      }

      views.push(
        chunk.subarray(
          Math.max(start, chunkStart) - chunkStart,
          Math.min(end, chunkEnd) - chunkStart,
        ),
      );
    }

    return views;
  }

  /*
   * Bytes read as `rowCount` lines as encode writes them, or why they are
   * not: every line, the last too, ends in a line feed, and holds one JSON
   * object, opening with "{" and closing with "}" - or, for the rows of a
   * JSONCompactEachRowWithNames body (#12225), one JSON array, opening with
   * "[" and closing with "]". Only the framing is read, at the speed of a
   * search for line feeds; the JSON in a line is ClickHouse's to read.
   */
  public static readLines(
    bytes: Buffer,
    rowCount: number,
    shape: JsonLineShape = "object",
  ): JsonEachRowLines | { error: string } {
    const opening: number = openingByte(shape);
    const closing: number = closingByte(shape);
    let lines: number = 0;
    let start: number = 0;

    while (start < bytes.byteLength) {
      const end: number = bytes.indexOf(LINE_FEED, start);

      if (end === -1) {
        return { error: `Row ${lines + 1} does not end in a line feed.` };
      }

      if (
        end === start ||
        bytes[start] !== opening ||
        bytes[end - 1] !== closing
      ) {
        return {
          error: `Row ${lines + 1} is not a JSON ${shape} on a line of its own.`,
        };
      }

      lines++;

      if (lines > rowCount) {
        return {
          error: `The body holds more rows than the ${rowCount} its header counts.`,
        };
      }

      start = end + 1;
    }

    if (lines !== rowCount) {
      return {
        error: `The body holds ${lines} rows; its header counts ${rowCount}.`,
      };
    }

    return {
      chunks: bytes.byteLength > 0 ? [bytes] : [],
      rowCount: rowCount,
      byteLength: bytes.byteLength,
    };
  }

  /*
   * The rows of lines, parsed: only for an insert that cannot take lines as
   * they are (a target with no insertJsonEachRowLines, or a transport).
   */
  public static decode(lines: JsonEachRowLines): Array<JSONObject> {
    const text: string = Buffer.concat(
      lines.chunks as Array<Uint8Array>,
    ).toString("utf-8");
    const rows: Array<JSONObject> = [];
    let start: number = 0;

    while (start < text.length) {
      let end: number = text.indexOf("\n", start);

      if (end === -1) {
        end = text.length;
      }

      if (end > start) {
        rows.push(JSON.parse(text.slice(start, end)) as JSONObject);
      }

      start = end + 1;
    }

    return rows;
  }

  // The body as the stream an exec() of the INSERT statement sends.
  public static toStream(chunks: ReadonlyArray<Buffer>): Readable {
    return Readable.from(chunks, { objectMode: false });
  }

  /*
   * Reads a response to its end - an INSERT answers with nothing - which is
   * what hands the HTTP connection back to the pool.
   */
  public static drain(response: Stream): Promise<void> {
    return new Promise<void>(
      (resolve: () => void, reject: (error: Error) => void) => {
        const readable: Readable = response as Readable;

        readable.on("error", reject);
        readable.on("end", () => {
          resolve();
        });
        readable.resume();
      },
    );
  }
}
