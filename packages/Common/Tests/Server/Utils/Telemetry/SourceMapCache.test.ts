import SourceMapCache, {
  IDLE_MS,
  KEPT_HEAP_BYTES,
} from "../../../../Server/Utils/Telemetry/SourceMapCache";
import SourceMapResolver, {
  ParsedBundle,
  SourceMapBundle,
} from "../../../../Server/Utils/Telemetry/SourceMapResolver";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * #12288: the source maps frames resolve through, read and parsed once and
 * kept - by row and when it was last written, up to KEPT_HEAP_BYTES of
 * heap, until unused for IDLE_MS - with a map being read read once for
 * every resolve asking for it, and one map read at a time.
 */

// The map SourceMapResolver.test.ts describes: four segments on one line.
const MAP: string = JSON.stringify({
  version: 3,
  file: "main.abc123.js",
  names: ["greet", "name", "onSelect"],
  sources: ["webpack://my-app/./src/greet.ts"],
  sourcesContent: ["export function greet(user) {}"],
  mappings: "AAAgBA,oBACRC,yBAIQC,eACPF",
});

function aMap(bundlePath: string = "main.abc123.js"): SourceMapBundle {
  return { bundlePath, content: MAP };
}

// The database, answering each read when the test says so.
interface SlowRead {
  read: () => Promise<SourceMapBundle | null>;
  reads: () => number;
  answer: (bundle: SourceMapBundle | null) => void;
  fail: (error: Error) => void;
}

function aSlowRead(): SlowRead {
  const waiting: Array<{
    resolve: (bundle: SourceMapBundle | null) => void;
    reject: (error: Error) => void;
  }> = [];
  let reads: number = 0;

  return {
    read: (): Promise<SourceMapBundle | null> => {
      reads++;

      return new Promise<SourceMapBundle | null>(
        (
          resolve: (bundle: SourceMapBundle | null) => void,
          reject: (error: Error) => void,
        ) => {
          waiting.push({ resolve, reject });
        },
      );
    },
    reads: (): number => {
      return reads;
    },
    answer: (bundle: SourceMapBundle | null): void => {
      waiting.shift()!.resolve(bundle);
    },
    fail: (error: Error): void => {
      waiting.shift()!.reject(error);
    },
  };
}

// Lets every read and resolve that can go on go on.
async function settle(): Promise<void> {
  for (let turn: number = 0; turn < 10; turn++) {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
  }
}

beforeEach(() => {
  SourceMapCache.clear();
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a map read once", () => {
  test("is kept: the next resolve asking for it reads nothing", async () => {
    let reads: number = 0;
    const read: () => Promise<SourceMapBundle | null> =
      async (): Promise<SourceMapBundle | null> => {
        reads++;
        return aMap();
      };

    const first: ParsedBundle | null = await SourceMapCache.get({
      key: "a",
      read,
    });
    const second: ParsedBundle | null = await SourceMapCache.get({
      key: "a",
      read,
    });

    expect(reads).toBe(1);
    expect(first).not.toBe(null);
    expect(second).toBe(first);
    expect(SourceMapCache.getKeptHeapBytes()).toBe(
      SourceMapResolver.heapBytesOf(first!, MAP.length),
    );
  });

  test("being read is read once for every resolve that asks for it meanwhile", async () => {
    const database: SlowRead = aSlowRead();

    const gets: Array<Promise<ParsedBundle | null>> = [1, 2, 3, 4, 5].map(
      (): Promise<ParsedBundle | null> => {
        return SourceMapCache.get({ key: "a", read: database.read });
      },
    );

    await settle();
    database.answer(aMap());

    const parsed: Array<ParsedBundle | null> = await Promise.all(gets);

    expect(database.reads()).toBe(1);
    expect(new Set(parsed).size).toBe(1);
    expect(parsed[0]).not.toBe(null);
  });

  test("one map is read and parsed at a time, however many resolves read at once", async () => {
    const database: SlowRead = aSlowRead();

    const gets: Array<Promise<ParsedBundle | null>> = ["a", "b", "c"].map(
      (key: string): Promise<ParsedBundle | null> => {
        return SourceMapCache.get({ key, read: database.read });
      },
    );

    await settle();
    expect(database.reads()).toBe(1);

    database.answer(aMap());
    await settle();
    expect(database.reads()).toBe(2);

    database.answer(aMap());
    await settle();
    expect(database.reads()).toBe(3);

    database.answer(aMap());
    expect((await Promise.all(gets)).includes(null)).toBe(false);
  });

  test("that fails fails every resolve waiting for it, is not kept, and the next resolve reads it again", async () => {
    const database: SlowRead = aSlowRead();

    const gets: Array<Promise<ParsedBundle | null>> = [1, 2, 3].map(
      (): Promise<ParsedBundle | null> => {
        return SourceMapCache.get({ key: "a", read: database.read });
      },
    );

    await settle();
    database.fail(new Error("Postgres is down"));

    const outcomes: Array<PromiseSettledResult<ParsedBundle | null>> =
      await Promise.allSettled(gets);

    for (const outcome of outcomes) {
      expect(outcome.status).toBe("rejected");
      expect(String((outcome as PromiseRejectedResult).reason)).toContain(
        "Postgres is down",
      );
    }

    expect(database.reads()).toBe(1);

    // The next read is not held up by the one that failed.
    const again: Promise<ParsedBundle | null> = SourceMapCache.get({
      key: "a",
      read: database.read,
    });

    await settle();
    database.answer(aMap());

    expect(await again).not.toBe(null);
    expect(database.reads()).toBe(2);
  });

  test("that will not parse is kept as none: read once", async () => {
    let reads: number = 0;
    const read: () => Promise<SourceMapBundle | null> =
      async (): Promise<SourceMapBundle | null> => {
        reads++;
        return { bundlePath: "main.abc123.js", content: "{not json" };
      };

    expect(await SourceMapCache.get({ key: "a", read })).toBe(null);
    expect(await SourceMapCache.get({ key: "a", read })).toBe(null);
    expect(reads).toBe(1);
  });

  test("gone since it was listed is none, and not kept", async () => {
    let reads: number = 0;
    const read: () => Promise<SourceMapBundle | null> =
      async (): Promise<SourceMapBundle | null> => {
        reads++;
        return null;
      };

    expect(await SourceMapCache.get({ key: "a", read })).toBe(null);
    expect(await SourceMapCache.get({ key: "a", read })).toBe(null);
    expect(reads).toBe(2);
    expect(SourceMapCache.getKeptHeapBytes()).toBe(0);
  });
});

describe("the kept maps", () => {
  // Each map reckoned at `heapBytes`, whatever it is.
  function reckonEachMapAt(heapBytes: number): void {
    jest.spyOn(SourceMapResolver, "heapBytesOf").mockReturnValue(heapBytes);
  }

  function readsOf(
    key: string,
    reads: Map<string, number>,
  ): {
    key: string;
    read: () => Promise<SourceMapBundle | null>;
  } {
    return {
      key,
      read: async (): Promise<SourceMapBundle | null> => {
        reads.set(key, (reads.get(key) || 0) + 1);
        return aMap();
      },
    };
  }

  test("take at most KEPT_HEAP_BYTES, the least recently used let go of first", async () => {
    reckonEachMapAt(KEPT_HEAP_BYTES / 2);
    const reads: Map<string, number> = new Map<string, number>();

    await SourceMapCache.get(readsOf("a", reads));
    await SourceMapCache.get(readsOf("b", reads));
    expect(SourceMapCache.getKeptHeapBytes()).toBe(KEPT_HEAP_BYTES);

    // a used again, so b is the least recently used when c comes.
    await SourceMapCache.get(readsOf("a", reads));
    await SourceMapCache.get(readsOf("c", reads));
    expect(SourceMapCache.getKeptHeapBytes()).toBe(KEPT_HEAP_BYTES);

    await SourceMapCache.get(readsOf("a", reads));
    await SourceMapCache.get(readsOf("c", reads));
    expect(reads.get("a")).toBe(1);
    expect(reads.get("c")).toBe(1);

    await SourceMapCache.get(readsOf("b", reads));
    expect(reads.get("b")).toBe(2);
    expect(SourceMapCache.getKeptHeapBytes()).toBe(KEPT_HEAP_BYTES);
  });

  test("never hold a map that takes more than KEPT_HEAP_BYTES on its own: it is used, and read again", async () => {
    reckonEachMapAt(KEPT_HEAP_BYTES + 1);
    const reads: Map<string, number> = new Map<string, number>();

    expect(await SourceMapCache.get(readsOf("a", reads))).not.toBe(null);
    expect(SourceMapCache.getKeptHeapBytes()).toBe(0);

    await SourceMapCache.get(readsOf("a", reads));
    expect(reads.get("a")).toBe(2);
  });

  test("let go of a map unused for IDLE_MS, and keep one used since", async () => {
    let now: number = Date.UTC(2026, 11, 3, 9, 0, 0);
    jest.spyOn(Date, "now").mockImplementation((): number => {
      return now;
    });
    const reads: Map<string, number> = new Map<string, number>();

    await SourceMapCache.get(readsOf("a", reads));
    await SourceMapCache.get(readsOf("b", reads));

    // b is used again just before it would be let go of; a is not.
    now += IDLE_MS - 1;
    await SourceMapCache.get(readsOf("b", reads));

    now += 1;
    await SourceMapCache.get(readsOf("b", reads));
    expect(SourceMapCache.getKeptHeapBytes()).toBe(
      SourceMapResolver.heapBytesOf(
        SourceMapResolver.parseBundle(aMap())!,
        MAP.length,
      ),
    );

    await SourceMapCache.get(readsOf("a", reads));
    expect(reads.get("a")).toBe(2);
    expect(reads.get("b")).toBe(1);
  });
});

describe("a map's key", () => {
  test("is its project, its row and when the row was last written", () => {
    const projectId: ObjectID = ObjectID.generate();
    const sourceMapId: ObjectID = ObjectID.generate();
    const writtenAt: Date = new Date("2026-12-03T09:00:00.000Z");

    const key: string = SourceMapCache.keyOf({
      projectId,
      sourceMapId,
      updatedAt: writtenAt,
    });

    expect(
      SourceMapCache.keyOf({
        projectId,
        sourceMapId,
        updatedAt: new Date(writtenAt.getTime()),
      }),
    ).toBe(key);

    for (const other of [
      SourceMapCache.keyOf({
        projectId,
        sourceMapId,
        updatedAt: new Date(writtenAt.getTime() + 1),
      }),
      SourceMapCache.keyOf({
        projectId,
        sourceMapId: ObjectID.generate(),
        updatedAt: writtenAt,
      }),
      SourceMapCache.keyOf({
        projectId: ObjectID.generate(),
        sourceMapId,
        updatedAt: writtenAt,
      }),
      SourceMapCache.keyOf({ projectId, sourceMapId }),
    ]) {
      expect(other).not.toBe(key);
    }
  });
});
