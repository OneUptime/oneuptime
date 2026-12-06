import { afterEach, describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import zlib from "zlib";
import OpenAPISpecThread, {
  MAX_WAITING_OPENAPI_SPEC_BUILDS,
  OPENAPI_SPEC_BUILD_TIME_LIMIT_IN_MS,
  OPENAPI_SPEC_WORKER_IDLE_TIME_IN_MS,
  OPENAPI_SPEC_WORKER_PATH,
  OpenAPISpecBuildError,
  OpenAPISpecBusyError,
  OpenAPISpecResponse,
} from "Common/Server/Utils/OpenAPISpecThread";
import { OpenApiSpecGroupKey } from "Common/Utils/ApiResourceCategories";

/*
 * The thread the App builds the OpenAPI spec in (#12168), against threads
 * that speak the same messages: Fixtures/FakeOpenAPISpecThread.cjs, which
 * does what the groups it is asked for say, and
 * Fixtures/OpenAPISpecThreadFailsToLoad.cjs. OpenAPISpecResponse.test.ts
 * builds the real spec in the real thread.
 *
 * Common's thread, tested here, in the App's tests: run from its
 * TypeScript, as Jest runs it, the thread starts every worker with ts-node
 * first, the fakes too, and ts-node is the App's (its own development server
 * loads its TypeScript, Common's included, through it). Common does not
 * install it, so its tests, which the Common Test job runs with Common's
 * packages alone, could not start one.
 */

const FAKE_THREAD: string = path.join(
  __dirname,
  "Fixtures",
  "FakeOpenAPISpecThread.cjs",
);
const FAILS_TO_LOAD: string = path.join(
  __dirname,
  "Fixtures",
  "OpenAPISpecThreadFailsToLoad.cjs",
);

// Each test starts threads of its own, each loading ts-node first.
const TEST_TIME_LIMIT_IN_MS: number = 60000;

// The fake reads what to do from the groups it is asked to build.
function asked(...groups: Array<string>): Array<OpenApiSpecGroupKey> {
  return groups as Array<OpenApiSpecGroupKey>;
}

interface FakeDocument {
  groups: Array<string>;
  threadId: number;
}

function documentOf(response: OpenAPISpecResponse): FakeDocument {
  return JSON.parse(
    zlib.gunzipSync(response.gzip).toString("utf8"),
  ) as FakeDocument;
}

function sleep(ms: number): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

// What a build that must fail was refused with.
async function refusal(build: Promise<OpenAPISpecResponse>): Promise<Error> {
  try {
    await build;
  } catch (error) {
    return error as Error;
  }

  throw new Error("The build was not refused.");
}

afterEach(() => {
  // Ends any thread a test left, and puts the default limits back.
  OpenAPISpecThread.configure({});
});

describe("OpenAPISpecThread", () => {
  test("the worker it starts by default is the one the images ship, beside it", () => {
    expect(path.basename(OPENAPI_SPEC_WORKER_PATH)).toBe(
      "OpenAPISpecWorker.cjs",
    );
    expect(path.dirname(OPENAPI_SPEC_WORKER_PATH)).toBe(
      path.join(__dirname, "..", "..", "..", "Common", "Server", "Utils"),
    );
    expect(fs.existsSync(OPENAPI_SPEC_WORKER_PATH)).toBe(true);
  });

  test("lets a build take five minutes, keeps its thread thirty seconds after the last, and lets eight wait", () => {
    expect(OPENAPI_SPEC_BUILD_TIME_LIMIT_IN_MS).toBe(5 * 60 * 1000);
    expect(OPENAPI_SPEC_WORKER_IDLE_TIME_IN_MS).toBe(30 * 1000);
    expect(MAX_WAITING_OPENAPI_SPEC_BUILDS).toBe(8);
  });

  test(
    "builds in a thread of its own, and gives back the gzipped JSON, its ETag and its size",
    async () => {
      OpenAPISpecThread.configure({ workerPath: FAKE_THREAD });
      expect(OpenAPISpecThread.isRunning()).toBe(false);

      const response: OpenAPISpecResponse = await OpenAPISpecThread.build(
        asked("core", "monitors"),
      );
      const document: FakeDocument = documentOf(response);

      expect(document.groups).toEqual(["core", "monitors"]);
      // Not the main thread, whose id is 0.
      expect(document.threadId).toBeGreaterThan(0);
      expect(response.etag).toBe(`W/"${document.threadId}-core,monitors"`);
      expect(response.bytes).toBe(
        zlib.gunzipSync(response.gzip).toString("utf8").length,
      );
      expect(Buffer.isBuffer(response.gzip)).toBe(true);
      expect(OpenAPISpecThread.isRunning()).toBe(true);
    },
    TEST_TIME_LIMIT_IN_MS,
  );

  test(
    "builds one at a time, in the order asked, in the same thread",
    async () => {
      OpenAPISpecThread.configure({ workerPath: FAKE_THREAD });
      const finished: Array<string> = [];
      const build: (name: string) => Promise<FakeDocument> = async (
        name: string,
      ): Promise<FakeDocument> => {
        const document: FakeDocument = documentOf(
          await OpenAPISpecThread.build(asked(name)),
        );
        finished.push(name);
        return document;
      };

      // The fake answers that it was asked for two at once, if it was.
      const documents: Array<FakeDocument> = await Promise.all([
        build("slow"),
        build("first"),
        build("slow"),
        build("second"),
      ]);

      expect(finished).toEqual(["slow", "first", "slow", "second"]);
      expect(
        new Set(
          documents.map((document: FakeDocument): number => {
            return document.threadId;
          }),
        ).size,
      ).toBe(1);
    },
    TEST_TIME_LIMIT_IN_MS,
  );

  test(
    "refuses a build when as many as it lets wait already do, and builds the rest",
    async () => {
      OpenAPISpecThread.configure({
        workerPath: FAKE_THREAD,
        maxWaitingBuilds: 2,
      });

      const running: Promise<OpenAPISpecResponse> = OpenAPISpecThread.build(
        asked("slow"),
      );
      const waiting: Array<Promise<OpenAPISpecResponse>> = [
        OpenAPISpecThread.build(asked("first")),
        OpenAPISpecThread.build(asked("second")),
      ];
      const error: Error = await refusal(
        OpenAPISpecThread.build(asked("third")),
      );

      expect(error).toBeInstanceOf(OpenAPISpecBusyError);
      expect(error.message).toBe(
        "OneUptime is building other OpenAPI specifications. Try again in a few seconds.",
      );

      expect(documentOf(await running).groups).toEqual(["slow"]);
      for (const build of waiting) {
        expect(documentOf(await build).groups).toHaveLength(1);
      }

      // Once they are built, asked again, it is built.
      expect(
        documentOf(await OpenAPISpecThread.build(asked("third"))).groups,
      ).toEqual(["third"]);
    },
    TEST_TIME_LIMIT_IN_MS,
  );

  test(
    "refuses a build its thread could not make, and goes on in the same thread",
    async () => {
      OpenAPISpecThread.configure({ workerPath: FAKE_THREAD });
      const before: FakeDocument = documentOf(
        await OpenAPISpecThread.build(asked("before")),
      );

      const error: Error = await refusal(
        OpenAPISpecThread.build(asked("fail")),
      );

      expect(error).toBeInstanceOf(OpenAPISpecBuildError);
      expect(error.message).toBe(
        "Building the OpenAPI specification failed: no such model",
      );
      expect(OpenAPISpecThread.isRunning()).toBe(true);

      const after: FakeDocument = documentOf(
        await OpenAPISpecThread.build(asked("after")),
      );
      expect(after.threadId).toBe(before.threadId);
    },
    TEST_TIME_LIMIT_IN_MS,
  );

  test(
    "refuses a build its thread answered with what is not a build",
    async () => {
      OpenAPISpecThread.configure({ workerPath: FAKE_THREAD });

      const error: Error = await refusal(
        OpenAPISpecThread.build(asked("garbage")),
      );

      expect(error).toBeInstanceOf(OpenAPISpecBuildError);
      expect(error.message).toBe("Building the OpenAPI specification failed.");
    },
    TEST_TIME_LIMIT_IN_MS,
  );

  test(
    "refuses the build whose thread ended, and builds those waiting in a new thread",
    async () => {
      OpenAPISpecThread.configure({ workerPath: FAKE_THREAD });
      const before: FakeDocument = documentOf(
        await OpenAPISpecThread.build(asked("before")),
      );

      const crashed: Promise<Error> = refusal(
        OpenAPISpecThread.build(asked("crash")),
      );
      const waiting: Promise<OpenAPISpecResponse> = OpenAPISpecThread.build(
        asked("after"),
      );

      const error: Error = await crashed;
      expect(error).toBeInstanceOf(OpenAPISpecBuildError);
      expect(error.message).toBe(
        "The OpenAPI specification's thread ended (exit code 7).",
      );

      const after: FakeDocument = documentOf(await waiting);
      expect(after.groups).toEqual(["after"]);
      expect(after.threadId).not.toBe(before.threadId);
    },
    TEST_TIME_LIMIT_IN_MS,
  );

  test(
    "refuses the build whose thread threw, and the next build gets a new thread",
    async () => {
      OpenAPISpecThread.configure({ workerPath: FAKE_THREAD });
      const before: FakeDocument = documentOf(
        await OpenAPISpecThread.build(asked("before")),
      );

      const error: Error = await refusal(
        OpenAPISpecThread.build(asked("throw")),
      );

      expect(error).toBeInstanceOf(OpenAPISpecBuildError);
      expect(error.message).toBe(
        "The OpenAPI specification's thread failed: the thread threw",
      );

      const after: FakeDocument = documentOf(
        await OpenAPISpecThread.build(asked("after")),
      );
      expect(after.threadId).not.toBe(before.threadId);
    },
    TEST_TIME_LIMIT_IN_MS,
  );

  test(
    "refuses every build waiting for a thread that could not load, and keeps no thread",
    async () => {
      OpenAPISpecThread.configure({ workerPath: FAILS_TO_LOAD });

      const errors: Array<Error> = await Promise.all([
        refusal(OpenAPISpecThread.build(asked("first"))),
        refusal(OpenAPISpecThread.build(asked("second"))),
        refusal(OpenAPISpecThread.build(asked("third"))),
      ]);

      for (const error of errors) {
        expect(error).toBeInstanceOf(OpenAPISpecBuildError);
        expect(error.message).toBe(
          "The OpenAPI specification's thread failed: cannot load the models",
        );
      }
      expect(OpenAPISpecThread.isRunning()).toBe(false);

      // Asked again, it tries again.
      const again: Error = await refusal(
        OpenAPISpecThread.build(asked("again")),
      );
      expect(again.message).toBe(
        "The OpenAPI specification's thread failed: cannot load the models",
      );
    },
    TEST_TIME_LIMIT_IN_MS,
  );

  test(
    "stops a build that runs past its time limit, ends its thread, and builds the next in a new one",
    async () => {
      OpenAPISpecThread.configure({
        workerPath: FAKE_THREAD,
        // The fake's thread loads ts-node first, which takes about a second.
        buildTimeLimitInMs: 5000,
      });
      const before: FakeDocument = documentOf(
        await OpenAPISpecThread.build(asked("before")),
      );

      const error: Error = await refusal(
        OpenAPISpecThread.build(asked("hang")),
      );

      expect(error).toBeInstanceOf(OpenAPISpecBuildError);
      expect(error.message).toBe(
        "Building the OpenAPI specification took too long, and was stopped.",
      );
      expect(OpenAPISpecThread.isRunning()).toBe(false);

      const after: FakeDocument = documentOf(
        await OpenAPISpecThread.build(asked("after")),
      );
      expect(after.threadId).not.toBe(before.threadId);
    },
    TEST_TIME_LIMIT_IN_MS,
  );

  test(
    "ends its thread once no build has come for its idle time, and starts a new one for the next",
    async () => {
      OpenAPISpecThread.configure({
        workerPath: FAKE_THREAD,
        idleTimeInMs: 200,
      });
      const first: FakeDocument = documentOf(
        await OpenAPISpecThread.build(asked("first")),
      );

      expect(OpenAPISpecThread.isRunning()).toBe(true);
      await sleep(1000);
      expect(OpenAPISpecThread.isRunning()).toBe(false);

      const second: FakeDocument = documentOf(
        await OpenAPISpecThread.build(asked("second")),
      );
      expect(second.threadId).not.toBe(first.threadId);
    },
    TEST_TIME_LIMIT_IN_MS,
  );

  test(
    "keeps its thread while builds come within its idle time",
    async () => {
      OpenAPISpecThread.configure({
        workerPath: FAKE_THREAD,
        idleTimeInMs: 1500,
      });
      const first: FakeDocument = documentOf(
        await OpenAPISpecThread.build(asked("first")),
      );

      await sleep(500);
      const second: FakeDocument = documentOf(
        await OpenAPISpecThread.build(asked("second")),
      );
      await sleep(500);
      const third: FakeDocument = documentOf(
        await OpenAPISpecThread.build(asked("third")),
      );

      expect(second.threadId).toBe(first.threadId);
      expect(third.threadId).toBe(first.threadId);
    },
    TEST_TIME_LIMIT_IN_MS,
  );

  test(
    "stop() refuses the builds running and waiting, and ends the thread",
    async () => {
      OpenAPISpecThread.configure({ workerPath: FAKE_THREAD });

      const running: Promise<Error> = refusal(
        OpenAPISpecThread.build(asked("hang")),
      );
      const waiting: Promise<Error> = refusal(
        OpenAPISpecThread.build(asked("after")),
      );

      OpenAPISpecThread.stop();

      for (const error of await Promise.all([running, waiting])) {
        expect(error).toBeInstanceOf(OpenAPISpecBuildError);
        expect(error.message).toBe(
          "The OpenAPI specification's thread was stopped.",
        );
      }
      expect(OpenAPISpecThread.isRunning()).toBe(false);
    },
    TEST_TIME_LIMIT_IN_MS,
  );
});
