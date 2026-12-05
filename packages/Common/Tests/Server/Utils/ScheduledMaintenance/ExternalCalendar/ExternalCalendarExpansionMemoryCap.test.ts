import { EXTERNAL_CALENDAR_MAX_BYTES } from "../../../../../Types/ScheduledMaintenance/ExternalCalendar";
import { NOW, smallestEvents } from "./ExternalCalendarFixtures";
import { beforeAll, describe, expect, test } from "@jest/globals";
import childProcess from "child_process";
import path from "path";

/*
 * AN EXTERNAL CALENDAR'S MEMORY CAP, IN A NODE STARTED AS THE APP STARTS (#12673).
 *
 * The App's start command always gives node --max-old-space-size (three quarters of
 * the container's memory), and that flag overrides the resourceLimits a worker thread
 * is started with. The worker that works out a calendar (ExternalCalendarExpansion)
 * could then grow to the App's own heap limit, not its 192 MB. This starts a node with
 * the flag, whatever flags jest itself runs with, and works out calendars there: esbuild
 * bundles the module, as OpenStackPolicyInLongRunningProcess.test.ts does, and the
 * calendars come in on stdin. Only results and times come back.
 */

const COMMON_ROOT: string = path.resolve(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "..",
);

const MODULE_DIRECTORY: string = path.join(
  COMMON_ROOT,
  "Server",
  "Utils",
  "ScheduledMaintenance",
  "ExternalCalendar",
);

interface Worked {
  ok: boolean;
  error?: string;
  events?: number;
  hasMoreEvents?: boolean;
  ms: number;
}

interface ProcessReport {
  // The heap limit of a worker started with a 24 MB cap of its own, in MB.
  cappedWorkerHeapLimitMb: number;
  // Past a cap of 24 MB.
  pastTheCap: Worked;
  // Under the same cap.
  underTheCap: Worked;
  // The largest calendar a link may answer, under the cap the App uses.
  largest: Worked;
}

const SCRIPT: string = String.raw`
  const esbuild = require("esbuild");
  const fs = require("fs");
  const path = require("path");
  const { Worker } = require("worker_threads");

  const input = JSON.parse(fs.readFileSync(0, "utf8"));

  const built = esbuild.buildSync({
    stdin: {
      contents: 'export { default as ExternalCalendarExpansion } from "./Server/Utils/ScheduledMaintenance/ExternalCalendar/ExternalCalendarExpansion";',
      resolveDir: process.cwd(),
      loader: "ts",
      sourcefile: "external-calendar-expansion.ts",
    },
    bundle: true,
    platform: "node",
    format: "cjs",
    packages: "external",
    tsconfig: path.join(process.cwd(), "tsconfig.json"),
    write: false,
    logLevel: "silent",
  });

  const bundle = { exports: {} };
  // The module finds its worker beside it, by its own directory.
  new Function("module", "exports", "require", "__dirname", built.outputFiles[0].text)(
    bundle,
    bundle.exports,
    require,
    input.moduleDirectory,
  );
  const ExternalCalendarExpansion = bundle.exports.ExternalCalendarExpansion;

  const capOfAWorker = () => {
    return new Promise((resolve) => {
      const worker = new Worker("setInterval(() => {}, 1000);", {
        eval: true,
        resourceLimits: { maxOldGenerationSizeMb: 24, maxYoungGenerationSizeMb: 32 },
      });

      worker.once("online", () => {
        worker.getHeapStatistics().then((heap) => {
          worker.terminate();
          resolve(Math.round(heap.heap_size_limit / 1048576));
        });
      });
    });
  };

  const work = async (text, options) => {
    const startedAt = Date.now();
    const result = await ExternalCalendarExpansion.expand(text, {
      now: new Date(input.now),
      ...options,
    });

    return {
      ok: result.ok,
      error: result.ok ? undefined : result.error,
      events: result.ok ? result.events.length : undefined,
      hasMoreEvents: result.ok ? result.hasMoreEvents : undefined,
      ms: Date.now() - startedAt,
    };
  };

  (async () => {
    const report = {
      cappedWorkerHeapLimitMb: await capOfAWorker(),
      pastTheCap: await work(input.pastTheCap, {
        memoryLimitInMb: 24,
        timeLimitInMs: 60 * 1000,
      }),
      underTheCap: await work(input.underTheCap, { memoryLimitInMb: 24 }),
      largest: await work(input.largest, {}),
    };

    process.stdout.write(JSON.stringify(report));
    process.exit(0);
  })().catch((error) => {
    process.stderr.write(String((error && error.stack) || error));
    process.exit(1);
  });
`;

function runAsTheAppRuns(): ProcessReport {
  const output: string = childProcess.execFileSync(
    process.execPath,
    // As the App's start command gives it: far more than the cap.
    ["--max-old-space-size=4096", "-e", SCRIPT],
    {
      cwd: COMMON_ROOT,
      encoding: "utf8",
      input: JSON.stringify({
        moduleDirectory: MODULE_DIRECTORY,
        now: NOW.toISOString(),
        // About 60 MB of heap to work out.
        pastTheCap: smallestEvents(2 * 1024 * 1024),
        underTheCap: smallestEvents(64 * 1024),
        largest: smallestEvents(EXTERNAL_CALENDAR_MAX_BYTES),
      }),
      maxBuffer: 16 * 1024 * 1024,
      timeout: 5 * 60 * 1000,
      stdio: ["pipe", "pipe", "pipe"],
    },
  );

  return JSON.parse(output) as ProcessReport;
}

describe("an external calendar's memory cap, in a node started with --max-old-space-size as the App is", () => {
  let report: ProcessReport;

  beforeAll(
    () => {
      report = runAsTheAppRuns();
    },
    5 * 60 * 1000,
  );

  test("there, a worker's own cap does not hold: what this suite is about", () => {
    expect(report.cappedWorkerHeapLimitMb).toBeGreaterThan(1024);
  });

  test("a calendar whose working out grows past the cap is stopped, long before the time limit", () => {
    expect(report.pastTheCap).toEqual({
      ok: false,
      error: "TooComplex",
      ms: expect.any(Number),
    });
    expect(report.pastTheCap.ms).toBeLessThan(20 * 1000);
  });

  test("a calendar that fits the cap is worked out", () => {
    expect(report.underTheCap.ok).toBe(true);
    expect(report.underTheCap.events).toBeGreaterThan(1000);
  });

  test("the largest calendar a link may answer, of the smallest events there are, is worked out under the cap the App uses", () => {
    expect(report.largest.ok).toBe(true);
    expect(report.largest.events).toBe(2000);
    // More than the maintenance calendar keeps: it says so.
    expect(report.largest.hasMoreEvents).toBe(true);
  });
});
