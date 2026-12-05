import { afterAll, describe, expect, jest, test } from "@jest/globals";
import crypto from "crypto";
import fs from "fs";
import { IntervalHistogram, monitorEventLoopDelay } from "perf_hooks";
import zlib from "zlib";
import LocalCache from "Common/Server/Infrastructure/LocalCache";
import { createExpressApp } from "Common/Server/Utils/Express";
import OpenAPIUtil, { OpenAPISpecResponse } from "Common/Server/Utils/OpenAPI";
import OpenAPISpecThread from "Common/Server/Utils/OpenAPISpecThread";
import { JSONObject } from "Common/Types/JSON";

/*
 * The App builds the OpenAPI spec in a thread of its own (OpenAPISpecThread,
 * #12168) and keeps only its gzipped JSON (OpenAPIUtil
 * .getOpenAPISpecResponse), which GET /api/openapi/spec serves: about 1 MB,
 * where generateOpenAPISpec's document kept 33 MB of the App's heap, and
 * where building it on the event loop held every request of the pod for
 * seconds. These build the real spec in the real thread and hold the kept
 * response to being exactly that document, as JSON, without the App keeping
 * the document itself or its event loop waiting for it.
 *
 * In the App's tests: from the TypeScript sources, the thread loads the
 * models through the App's ts-node, as the App's development server does.
 * Common does not install ts-node, and the Common Test job runs Common's
 * tests with Common's packages alone.
 */

const WEAK_ETAG: RegExp = /^W\/"[0-9a-f]+-[A-Za-z0-9+/]{27}"$/u;

/*
 * The longest the event loop may wait while the thread builds the spec. The
 * build is seven to ten seconds of CPU, so on the event loop it shows as a
 * wait that long (the control below); off it, the loop waits for nothing
 * but the machine, which a busy test machine can make a few hundred ms.
 */
const MAX_EVENT_LOOP_DELAY_IN_MS: number = 1000;

// Loading the models through ts-node in the thread, then building the spec.
const BUILD_TIME_LIMIT_IN_MS: number = 600000;

// Every thread's nice value, by its id: Linux keeps one for each thread.
function niceOfEachThread(): Map<number, number> {
  const nice: Map<number, number> = new Map<number, number>();

  for (const thread of fs.readdirSync("/proc/self/task")) {
    const stat: string = fs.readFileSync(
      `/proc/self/task/${thread}/stat`,
      "utf8",
    );
    // After "(name) ", from the state (field 3): nice is field 19.
    const fields: Array<string> = stat
      .slice(stat.lastIndexOf(")") + 2)
      .split(" ");
    nice.set(Number(thread), Number(fields[16]));
  }

  return nice;
}

const onLinux: typeof test.skip = fs.existsSync("/proc/thread-self")
  ? test
  : test.skip;

function sleep(ms: number): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

afterAll(() => {
  OpenAPISpecThread.stop();
});

describe("the OpenAPI spec the App keeps", () => {
  let response: OpenAPISpecResponse;
  let json: string = "";
  let mainThreadNice: number | undefined = undefined;

  test(
    "is built in a thread of its own, without keeping the document, while the event loop goes on",
    async () => {
      expect(LocalCache.getJSON("openapi", "spec")).toBeUndefined();
      expect(OpenAPISpecThread.isRunning()).toBe(false);
      if (fs.existsSync("/proc/thread-self")) {
        mainThreadNice = niceOfEachThread().get(process.pid);
      }

      const delay: IntervalHistogram = monitorEventLoopDelay({
        resolution: 10,
      });
      delay.enable();
      try {
        // Its first sample is where it measures from: before the build.
        await sleep(100);
        response = await OpenAPIUtil.getOpenAPISpecResponse();
        await sleep(100);
      } finally {
        delay.disable();
      }
      json = zlib.gunzipSync(response.gzip).toString("utf8");

      // The 33 MB document was never this thread's.
      expect(LocalCache.getJSON("openapi", "spec")).toBeUndefined();
      expect(json.length).toBeGreaterThan(1000000);
      expect(OpenAPISpecThread.isRunning()).toBe(true);
      expect(delay.count).toBeGreaterThan(0);
      expect(delay.max / 1e6).toBeLessThan(MAX_EVENT_LOOP_DELAY_IN_MS);
    },
    BUILD_TIME_LIMIT_IN_MS,
  );

  onLinux(
    "is built at the lowest priority, and the event loop's thread keeps its own",
    () => {
      // The thread stays a while after its build, at the priority it set.
      expect(OpenAPISpecThread.isRunning()).toBe(true);
      const nice: Map<number, number> = niceOfEachThread();
      const lowest: Array<number> = [...nice.entries()]
        .filter(([thread, value]: [number, number]): boolean => {
          return thread !== process.pid && value === 19;
        })
        .map(([thread]: [number, number]): number => {
          return thread;
        });

      expect(lowest.length).toBeGreaterThanOrEqual(1);
      expect(nice.get(process.pid)).toBe(mainThreadNice);
    },
  );

  test("is kept: asked again, it is the same response, built once", async () => {
    const build: ReturnType<typeof jest.fn> = jest.spyOn(
      OpenAPISpecThread,
      "build",
    ) as unknown as ReturnType<typeof jest.fn>;

    try {
      expect(await OpenAPIUtil.getOpenAPISpecResponse()).toBe(response);
      expect(build).not.toHaveBeenCalled();
    } finally {
      build.mockRestore();
    }
  });

  test(
    "is the document generateOpenAPISpec builds, as JSON, byte for byte: a build the event loop would wait seconds for",
    async () => {
      const delay: IntervalHistogram = monitorEventLoopDelay({
        resolution: 10,
      });
      delay.enable();
      // Its first sample is where it measures from: before the build.
      await sleep(100);
      const document: JSONObject = OpenAPIUtil.generateOpenAPISpec();
      // And the next, after it, sees how long the loop waited for it.
      await sleep(100);
      delay.disable();

      // The control: the same measure sees the build when it runs here.
      expect(delay.max / 1e6).toBeGreaterThan(MAX_EVENT_LOOP_DELAY_IN_MS);

      expect(json).toBe(JSON.stringify(document));
      expect(response.bytes).toBe(Buffer.byteLength(json, "utf8"));
    },
    BUILD_TIME_LIMIT_IN_MS,
  );

  test("is the gzip this thread would make of it", () => {
    expect(response.gzip.equals(zlib.gzipSync(Buffer.from(json, "utf8")))).toBe(
      true,
    );
  });

  test("is a fraction of the JSON's size, in a buffer of its own", () => {
    expect(response.gzip.length).toBeLessThan(response.bytes / 10);
    // Not a slice that keeps a bigger buffer alive.
    expect(response.gzip.buffer.byteLength - response.gzip.length).toBeLessThan(
      64 * 1024,
    );
  });

  test("has a weak ETag of the JSON: its length and its SHA-1", () => {
    const buffer: Buffer = Buffer.from(json, "utf8");
    const hash: string = crypto
      .createHash("sha1")
      .update(buffer)
      .digest("base64")
      .slice(0, 27);

    expect(response.etag).toMatch(WEAK_ETAG);
    expect(response.etag).toBe(`W/"${buffer.length.toString(16)}-${hash}"`);
  });

  test("has the ETag Express gave the document before, so a client's copy stays fresh across the upgrade", () => {
    /*
     * The route sent the document with res.send, which tagged its JSON with
     * Express's default weak ETag. A client holding that tag gets a 304.
     */
    const expressEtag: string = createExpressApp().get("etag fn")(json, "utf8");

    expect(response.etag).toBe(expressEtag);
  });

  test("is still a well-formed OpenAPI 3 document", () => {
    const document: JSONObject = JSON.parse(json) as JSONObject;

    expect(String(document["openapi"])).toMatch(/^3\./u);
    expect(Object.keys(document["paths"] as JSONObject).length).toBeGreaterThan(
      100,
    );
    expect(
      Object.keys(
        (document["components"] as JSONObject)["schemas"] as JSONObject,
      ).length,
    ).toBeGreaterThan(100);
  });
});
