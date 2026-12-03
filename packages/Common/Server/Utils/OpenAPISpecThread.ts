import { OpenApiSpecGroupKey } from "../../Utils/ApiResourceCategories";
import path from "path";
// Node's own timers, which unref: the thread never keeps a process alive.
import timers from "timers";
import { types } from "util";
import { Worker } from "worker_threads";

/*
 * THE THREAD THE OPENAPI SPEC IS BUILT IN (OpenAPISpecWorker.cjs), #12168.
 *
 * Building the spec walks every model, seven to ten seconds of CPU, and the
 * JSON.stringify, SHA-1 and gzip of the 24 MB document after it are single
 * synchronous steps too. On the App's event loop, everything in flight on
 * the pod waited for it: once at every start, a few seconds after the pod
 * became ready, and again for each ?group= combination asked for. Here it
 * runs in a worker thread, at the lowest priority, and the event loop
 * receives only the gzipped JSON (about 1 MB) and its ETag.
 *
 * In an image, the whole spec is not built here any more: the image builds
 * it when it is built, and the App reads it (OpenAPISpecPrebuilt, #12497).
 * The thread builds the ?group= specs, and the whole spec where there is no
 * prebuilt one (the App run from its TypeScript sources).
 *
 * One build at a time, in the order asked: the thread takes one core at
 * most, however many builds are asked for. At most
 * MAX_WAITING_OPENAPI_SPEC_BUILDS wait behind it, and one more is refused
 * (OpenAPISpecBusyError), so ?group= combinations cannot queue up work
 * without end. The thread loads the models once (about 110 MB of heap from
 * the compiled JavaScript), builds what is asked while it runs, and ends
 * OPENAPI_SPEC_WORKER_IDLE_TIME_IN_MS after the last build: nothing it
 * loaded or built stays in the App. A build that takes longer than
 * OPENAPI_SPEC_BUILD_TIME_LIMIT_IN_MS ends the thread.
 *
 * The thread runs what the App runs: the JavaScript the image compiled
 * (TsNode/Precompile.js), with the flags the App started with. From the
 * TypeScript sources (ts-node in development, Jest in tests) it loads them
 * through ts-node, as the App's own development server does.
 *
 * The thread is unref'd: it never keeps a process alive on its own.
 */

export const OPENAPI_SPEC_WORKER_PATH: string = path.join(
  __dirname,
  "OpenAPISpecWorker.cjs",
);

// Loading the models and building the whole spec, with room to spare.
export const OPENAPI_SPEC_BUILD_TIME_LIMIT_IN_MS: number = 5 * 60 * 1000;

// How long the thread stays after its last build, for the next one.
export const OPENAPI_SPEC_WORKER_IDLE_TIME_IN_MS: number = 30 * 1000;

// Builds that may wait behind the one running.
export const MAX_WAITING_OPENAPI_SPEC_BUILDS: number = 8;

/*
 * Loads the App's TypeScript into the thread, when the App runs from its
 * TypeScript: the thread does not share the main thread's module loader.
 */
const TYPESCRIPT_LOADER: string = "ts-node/register/transpile-only";

export interface OpenAPISpecResponse {
  gzip: Buffer;
  etag: string;
  // The JSON's size in bytes, before gzip.
  bytes: number;
}

// Too many builds wait already: asked again in a few seconds, it is served.
export class OpenAPISpecBusyError extends Error {}

// The thread could not build the spec.
export class OpenAPISpecBuildError extends Error {}

/*
 * What a thread threw: an Error's message, or whatever else it threw. Not
 * instanceof Error: the thread's error may come from another realm (Jest's).
 */
function messageOf(error: unknown): string {
  const message: unknown =
    error && typeof error === "object"
      ? (error as { message?: unknown }).message
      : undefined;

  return typeof message === "string" ? message : String(error);
}

interface Build {
  id: number;
  groups: Array<OpenApiSpecGroupKey>;
  resolve: (response: OpenAPISpecResponse) => void;
  reject: (error: Error) => void;
}

export interface OpenAPISpecThreadOptions {
  // Another thread speaking the same messages: tests.
  workerPath?: string | undefined;
  buildTimeLimitInMs?: number | undefined;
  idleTimeInMs?: number | undefined;
  maxWaitingBuilds?: number | undefined;
}

export default class OpenAPISpecThread {
  private static options: OpenAPISpecThreadOptions = {};
  private static worker: Worker | null = null;
  // Whether the running thread loaded the models and listens for builds.
  private static workerReady: boolean = false;
  private static running: Build | null = null;
  private static waiting: Array<Build> = [];
  private static nextId: number = 1;
  private static buildTimer: NodeJS.Timeout | null = null;
  private static idleTimer: NodeJS.Timeout | null = null;

  // Test seam: other limits, or another worker. Stops the running thread.
  public static configure(options: OpenAPISpecThreadOptions): void {
    OpenAPISpecThread.stop();
    OpenAPISpecThread.options = { ...options };
  }

  // Whether a thread is running now (tests).
  public static isRunning(): boolean {
    return OpenAPISpecThread.worker !== null;
  }

  /*
   * The spec's gzipped JSON and ETag, built in the thread: the whole spec
   * for no groups, or the spec of these groups.
   */
  public static build(
    groups: ReadonlyArray<OpenApiSpecGroupKey>,
  ): Promise<OpenAPISpecResponse> {
    if (
      OpenAPISpecThread.waiting.length >=
      (OpenAPISpecThread.options.maxWaitingBuilds ??
        MAX_WAITING_OPENAPI_SPEC_BUILDS)
    ) {
      return Promise.reject(
        new OpenAPISpecBusyError(
          "OneUptime is building other OpenAPI specifications. Try again in a few seconds.",
        ),
      );
    }

    return new Promise<OpenAPISpecResponse>(
      (
        resolve: (response: OpenAPISpecResponse) => void,
        reject: (error: Error) => void,
      ): void => {
        OpenAPISpecThread.waiting.push({
          id: OpenAPISpecThread.nextId++,
          groups: [...groups],
          resolve,
          reject,
        });
        OpenAPISpecThread.runNext();
      },
    );
  }

  // Ends the thread now. A build running or waiting is refused.
  public static stop(): void {
    const error: OpenAPISpecBuildError = new OpenAPISpecBuildError(
      "The OpenAPI specification's thread was stopped.",
    );
    const builds: Array<Build> = [
      ...(OpenAPISpecThread.running ? [OpenAPISpecThread.running] : []),
      ...OpenAPISpecThread.waiting,
    ];

    OpenAPISpecThread.running = null;
    OpenAPISpecThread.waiting = [];
    OpenAPISpecThread.endWorker();

    for (const build of builds) {
      build.reject(error);
    }
  }

  private static runNext(): void {
    if (OpenAPISpecThread.running) {
      return;
    }

    const build: Build | undefined = OpenAPISpecThread.waiting.shift();

    if (!build) {
      OpenAPISpecThread.endWhenIdle();
      return;
    }

    OpenAPISpecThread.clearIdleTimer();
    OpenAPISpecThread.running = build;

    const worker: Worker =
      OpenAPISpecThread.worker || OpenAPISpecThread.startWorker();

    OpenAPISpecThread.buildTimer = timers.setTimeout((): void => {
      OpenAPISpecThread.onBuildTimedOut(worker);
    }, OpenAPISpecThread.options.buildTimeLimitInMs ?? OPENAPI_SPEC_BUILD_TIME_LIMIT_IN_MS);
    OpenAPISpecThread.buildTimer.unref();

    worker.postMessage({ id: build.id, groups: build.groups });
  }

  private static startWorker(): Worker {
    /*
     * From the TypeScript sources, the thread loads them through ts-node;
     * from the compiled JavaScript, it starts with the App's own flags (the
     * stack-trace support its start command requires first).
     */
    const runsTypeScript: boolean = path.extname(__filename) === ".ts";
    const worker: Worker = new Worker(
      OpenAPISpecThread.options.workerPath || OPENAPI_SPEC_WORKER_PATH,
      runsTypeScript ? { execArgv: ["--require", TYPESCRIPT_LOADER] } : {},
    );

    worker.unref();
    OpenAPISpecThread.worker = worker;
    OpenAPISpecThread.workerReady = false;

    worker.on("message", (message: unknown): void => {
      OpenAPISpecThread.onMessage(worker, message);
    });
    worker.on("error", (error: unknown): void => {
      OpenAPISpecThread.onWorkerFailed(
        worker,
        new OpenAPISpecBuildError(
          `The OpenAPI specification's thread failed: ${messageOf(error)}`,
        ),
      );
    });
    worker.on("messageerror", (error: unknown): void => {
      OpenAPISpecThread.onWorkerFailed(
        worker,
        new OpenAPISpecBuildError(
          `The OpenAPI specification's thread sent what could not be read: ${messageOf(error)}`,
        ),
      );
    });
    worker.on("exit", (code: number): void => {
      OpenAPISpecThread.onWorkerFailed(
        worker,
        new OpenAPISpecBuildError(
          `The OpenAPI specification's thread ended (exit code ${code}).`,
        ),
      );
    });

    return worker;
  }

  private static onMessage(worker: Worker, message: unknown): void {
    if (worker !== OpenAPISpecThread.worker) {
      return;
    }

    const answer: Record<string, unknown> =
      message && typeof message === "object"
        ? (message as Record<string, unknown>)
        : {};

    if (answer["type"] === "ready") {
      OpenAPISpecThread.workerReady = true;
      return;
    }

    const build: Build | null = OpenAPISpecThread.running;

    if (!build || answer["id"] !== build.id) {
      return;
    }

    OpenAPISpecThread.clearBuildTimer();
    OpenAPISpecThread.running = null;

    const gzip: unknown = answer["gzip"];
    const etag: unknown = answer["etag"];
    const bytes: unknown = answer["bytes"];

    if (
      answer["type"] === "built" &&
      // Not instanceof: the thread's bytes may come from another realm (Jest's).
      types.isUint8Array(gzip) &&
      typeof etag === "string" &&
      typeof bytes === "number"
    ) {
      // A buffer of its own, exactly the gzip's size.
      build.resolve({ gzip: Buffer.from(gzip), etag, bytes });
    } else {
      build.reject(
        new OpenAPISpecBuildError(
          typeof answer["message"] === "string"
            ? `Building the OpenAPI specification failed: ${answer["message"]}`
            : "Building the OpenAPI specification failed.",
        ),
      );
    }

    OpenAPISpecThread.runNext();
  }

  /*
   * The thread failed or ended on its own. The build it ran is refused. If
   * it never loaded the models, those waiting would fail the same way, and
   * are refused too; otherwise they go on in a new thread.
   */
  private static onWorkerFailed(worker: Worker, error: Error): void {
    if (worker !== OpenAPISpecThread.worker) {
      return;
    }

    const loaded: boolean = OpenAPISpecThread.workerReady;
    const refused: Array<Build> = OpenAPISpecThread.endRunning();

    if (!loaded) {
      refused.push(...OpenAPISpecThread.waiting);
      OpenAPISpecThread.waiting = [];
    }

    for (const build of refused) {
      build.reject(error);
    }

    OpenAPISpecThread.runNext();
  }

  // A build ran past its time: it is refused, and its thread ended.
  private static onBuildTimedOut(worker: Worker): void {
    if (worker !== OpenAPISpecThread.worker) {
      return;
    }

    const error: OpenAPISpecBuildError = new OpenAPISpecBuildError(
      "Building the OpenAPI specification took too long, and was stopped.",
    );

    for (const build of OpenAPISpecThread.endRunning()) {
      build.reject(error);
    }

    OpenAPISpecThread.runNext();
  }

  // Ends the thread, and gives back the build it ran, to be refused.
  private static endRunning(): Array<Build> {
    const build: Build | null = OpenAPISpecThread.running;

    OpenAPISpecThread.running = null;
    OpenAPISpecThread.endWorker();

    return build ? [build] : [];
  }

  private static endWhenIdle(): void {
    if (!OpenAPISpecThread.worker || OpenAPISpecThread.idleTimer) {
      return;
    }

    OpenAPISpecThread.idleTimer = timers.setTimeout((): void => {
      OpenAPISpecThread.idleTimer = null;

      if (!OpenAPISpecThread.running && !OpenAPISpecThread.waiting.length) {
        OpenAPISpecThread.endWorker();
      }
    }, OpenAPISpecThread.options.idleTimeInMs ?? OPENAPI_SPEC_WORKER_IDLE_TIME_IN_MS);
    OpenAPISpecThread.idleTimer.unref();
  }

  private static endWorker(): void {
    const worker: Worker | null = OpenAPISpecThread.worker;

    OpenAPISpecThread.worker = null;
    OpenAPISpecThread.workerReady = false;
    OpenAPISpecThread.clearBuildTimer();
    OpenAPISpecThread.clearIdleTimer();

    if (worker) {
      void worker.terminate().catch((): void => {
        // Already ended.
      });
    }
  }

  private static clearBuildTimer(): void {
    if (OpenAPISpecThread.buildTimer) {
      timers.clearTimeout(OpenAPISpecThread.buildTimer);
      OpenAPISpecThread.buildTimer = null;
    }
  }

  private static clearIdleTimer(): void {
    if (OpenAPISpecThread.idleTimer) {
      timers.clearTimeout(OpenAPISpecThread.idleTimer);
      OpenAPISpecThread.idleTimer = null;
    }
  }
}
