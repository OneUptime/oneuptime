import ObjectID from "../../../Types/ObjectID";
import OldestKeyMap from "../../../Utils/OldestKeyMap";
import SourceMapResolver, {
  ParsedBundle,
  SourceMapBundle,
} from "./SourceMapResolver";

/*
 * THE SOURCE MAPS FRAMES RESOLVE THROUGH, READ AND PARSED ONCE (#12288).
 *
 * Opening a browser exception resolves its frames through the maps uploaded
 * for its release (TelemetrySourceMapService.resolveFramesForService), and
 * so does the data security scan when it reads a RUM application's stacks.
 * A map is up to 50 MB of JSON in Postgres. Parsed and decoded, it takes six
 * to eight times that in heap (SourceMapResolver.heapBytesOf). Each view
 * used to read every map again and parse it again, so a team triaging an
 * incident read and parsed the same maps once per view.
 *
 * Here a map is read and parsed once, then kept:
 * - by its JSON's hash, for a map that names its JSON by hash (#12293,
 *   keyOfContent): every release of the service that uploaded the same
 *   JSON shares one read and one parse. A map uploaded before, which holds
 *   its JSON, by its stored row and when that row was last written
 *   (keyOf): a bundle uploaded again is a new row, and is read again.
 * - up to KEPT_HEAP_BYTES of heap, as heapBytesOf reckons it, the least
 *   recently used map let go of first. A map that takes more than that on
 *   its own is used and let go of, never kept.
 * - until it has gone unused for IDLE_MS, so a process nobody views
 *   exceptions on lets go of its maps.
 *
 * A map being read is read once for every resolve that asks for it
 * meanwhile. A process reads and parses one map at a time, so what
 * resolution holds beyond the kept maps is the one map being read, however
 * many resolves are under way.
 */

// About how much heap the kept maps may take, in bytes.
export const KEPT_HEAP_BYTES: number = 128 * 1024 * 1024;

// How long a map is kept after it was last used.
export const IDLE_MS: number = 30 * 60 * 1000;

// What a map that would not parse is reckoned to take, kept as none.
const MALFORMED_HEAP_BYTES: number = 64;

interface KeptMap {
  parsed: ParsedBundle | null;
  heapBytes: number;
  usedAt: number;
}

export default class SourceMapCache {
  // Least recently used first.
  private static kept: OldestKeyMap<string, KeptMap> = new OldestKeyMap<
    string,
    KeptMap
  >();

  private static keptHeapBytes: number = 0;

  // The reads under way, by map. Each lasts as long as its read.
  private static reading: Map<string, Promise<ParsedBundle | null>> = new Map<
    string,
    Promise<ParsedBundle | null>
  >();

  // Settles when the read before the next one is done: one read at a time.
  private static lastRead: Promise<void> = Promise.resolve();

  // A map's key: its row, and when that row was last written.
  public static keyOf(data: {
    projectId: ObjectID;
    sourceMapId: ObjectID;
    updatedAt?: Date | undefined;
  }): string {
    const updatedAt: number | null = data.updatedAt
      ? new Date(data.updatedAt).getTime()
      : null;

    return `${data.projectId.toString()}|${data.sourceMapId.toString()}|${
      updatedAt === null ? "" : updatedAt
    }`;
  }

  /*
   * A map named by its JSON's hash (#12293): the JSON, kept once for its
   * service. The same JSON is the same map, whichever release uploaded it.
   */
  public static keyOfContent(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    contentHash: string;
  }): string {
    return `${data.projectId.toString()}|${data.serviceId.toString()}|sha256:${data.contentHash}`;
  }

  // The heap the kept maps take, as heapBytesOf reckons it.
  public static getKeptHeapBytes(): number {
    return this.keptHeapBytes;
  }

  public static clear(): void {
    this.kept.clear();
    this.keptHeapBytes = 0;
    this.reading.clear();
    this.lastRead = Promise.resolve();
  }

  /*
   * The parsed map kept under `key`; else the one being read for it; else
   * read with `read` and parsed now. Null when the map is gone or will not
   * parse. A read that fails fails every resolve waiting for it, and is not
   * kept, so the next resolve reads again.
   */
  public static async get(data: {
    key: string;
    read: () => Promise<SourceMapBundle | null>;
  }): Promise<ParsedBundle | null> {
    const now: number = Date.now();

    this.letGoOfIdle(now);

    const kept: KeptMap | undefined = this.kept.get(data.key);

    if (kept) {
      // Used again: the most recently used is let go of last.
      this.kept.delete(data.key);
      kept.usedAt = now;
      this.kept.set(data.key, kept);

      return kept.parsed;
    }

    const reading: Promise<ParsedBundle | null> | undefined = this.reading.get(
      data.key,
    );

    if (reading) {
      return await reading;
    }

    const read: Promise<ParsedBundle | null> = this.readInTurn(data);

    this.reading.set(data.key, read);

    try {
      return await read;
    } finally {
      /*
       * A map read is kept by now, so a resolve that comes after finds it.
       * An entry a later read put in its place is left alone.
       */
      if (this.reading.get(data.key) === read) {
        this.reading.delete(data.key);
      }
    }
  }

  // Reads and parses the map once the read before it is done, and keeps it.
  private static async readInTurn(data: {
    key: string;
    read: () => Promise<SourceMapBundle | null>;
  }): Promise<ParsedBundle | null> {
    const before: Promise<void> = this.lastRead;
    let done!: () => void;

    this.lastRead = new Promise<void>((resolve: () => void) => {
      done = resolve;
    });

    try {
      await before;

      const bundle: SourceMapBundle | null = await data.read();

      // Gone since it was listed: nothing to keep.
      if (!bundle) {
        return null;
      }

      const parsed: ParsedBundle | null = SourceMapResolver.parseBundle(bundle);

      /*
       * Decoded here, in turn, as the first frame resolved through it would
       * decode it: the one map at a time is the map with its segments.
       */
      const heapBytes: number = parsed
        ? SourceMapResolver.heapBytesOf(parsed, bundle.content.length)
        : MALFORMED_HEAP_BYTES;

      this.keep(data.key, parsed, heapBytes);

      return parsed;
    } finally {
      done();
    }
  }

  private static keep(
    key: string,
    parsed: ParsedBundle | null,
    heapBytes: number,
  ): void {
    const existing: KeptMap | undefined = this.kept.get(key);

    if (existing) {
      this.keptHeapBytes -= existing.heapBytes;
      this.kept.delete(key);
    }

    // A map that takes more than the kept maps may is used, not kept.
    if (heapBytes > KEPT_HEAP_BYTES) {
      return;
    }

    while (this.keptHeapBytes + heapBytes > KEPT_HEAP_BYTES) {
      const oldest: string | undefined = this.kept.oldestKey();

      if (oldest === undefined) {
        break;
      }

      this.keptHeapBytes -= this.kept.get(oldest)!.heapBytes;
      this.kept.delete(oldest);
    }

    this.kept.set(key, { parsed, heapBytes, usedAt: Date.now() });
    this.keptHeapBytes += heapBytes;
  }

  // Lets go of the maps unused for IDLE_MS, the least recently used first.
  private static letGoOfIdle(now: number): void {
    for (;;) {
      const oldest: string | undefined = this.kept.oldestKey();

      if (oldest === undefined) {
        return;
      }

      const kept: KeptMap = this.kept.get(oldest)!;

      if (kept.usedAt + IDLE_MS > now) {
        return;
      }

      this.keptHeapBytes -= kept.heapBytes;
      this.kept.delete(oldest);
    }
  }
}
