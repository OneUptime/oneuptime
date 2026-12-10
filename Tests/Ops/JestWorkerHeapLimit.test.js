"use strict";

/**
 * App's, Common's and ee's jest workers are restarted before they reach their
 * heap ceiling (#13510).
 *
 * App and Common run their suites on two jest workers with a 4 GB heap each,
 * and ee on three (the number jest picks itself on CI's four-CPU runner):
 * each package's `npm run test` gives node --max-old-space-size=4096, which
 * jest-worker hands every worker it forks. A worker runs one test file after
 * another, and its heap holds more than the file it is running:
 *   - jest's transform cache keeps every module the worker has loaded, its
 *     compiled code with the source map and its source, for the worker's
 *     whole life: about 800 MB by the middle of App Test's shard 4 of 10;
 *   - a finished file's whole context - every module it loaded, every test
 *     function - can stay alive for many files after it. In App's shard 4 the
 *     first file to load the server's models (EvaluateSlos,
 *     ProxmoxNativeSilentNodeAlerts) left 1500 to 2100 MB behind, and the docs
 *     suites a few hundred MB each. One way it happens: the Azure SDK's
 *     bundles (@azure/core-rest-pipeline, @typespec/ts-http-runtime), which
 *     Common's Microsoft Teams code loads, build their
 *     `import process from "node:process"` from the process object's
 *     prototype, and V8 then gives the process object jest makes for each
 *     later file a hidden class that keeps that file's realm alive.
 * So each worker held 3400 to 3700 MB after a full garbage collection by the
 * shard's middle, and on the 18.5.0 release branch one reached its 4 GB
 * twice ("Ineffective mark-compacts near heap limit", 12 and 17 minutes in).
 * Jest 28's worker pool has no way to stop a worker that grows so, and when
 * one dies of it the pool never answers for the file it was running: the job
 * printed nothing more until its 30-minute cap. ee's suites load App's and
 * Common's server code too: run on jest 28 as test.ee.yaml runs them, each of
 * its three workers held 3600 to 3750 MB by its 60th to 150th file, and one
 * ran out of its 4 GB after 62 files, leaving the run to hang at 355 of its
 * 356 suites.
 *
 * Jest 29's workerIdleMemoryLimit restarts a worker after a test file
 * whenever its heap is above the limit, which empties all of that; and its
 * pool reports a worker that runs out of memory as a failed file. At 2 GiB,
 * shard 4's workers went no higher than 3000 MB, run as CI runs them. This
 * holds App, Common and ee to:
 *   - jest 29 or later, as package.json asks and as the lockfile installs,
 *     with the jest packages a test loads (its globals and mocks, its
 *     environment, the runtime and the worker pool) and ts-jest of the same
 *     major;
 *   - a workerIdleMemoryLimit given as a size - a fraction or a percentage is
 *     of the machine's memory, which differs between a runner and a laptop -
 *     that leaves at least 2 GiB of the worker's heap ceiling for the next
 *     file: a file that loads the server's models takes a fresh worker's
 *     heap to 2270 to 2800 MB. It is a global option, so with `projects`, as
 *     ee's config has, jest reads it at the top level only, where this reads
 *     it;
 *   - a test script that runs jest on its worker pool, where the limit
 *     applies: jest ignores it in band.
 */

const fs = require("fs");
const path = require("path");

const REPO_ROOT = path.resolve(__dirname, "..", "..");

// The first jest whose worker pool restarts a worker past a heap limit.
const FIRST_JEST_WITH_THE_LIMIT = 29;

// What a worker's heap ceiling must keep free above the limit, for one file.
const ROOM_FOR_ONE_FILE = 2 * 1024 * 1024 * 1024;

// The jest packages a test file runs on, which must be jest's own major.
const JEST_PACKAGES = [
  "jest",
  "@jest/core",
  "jest-worker",
  "jest-runner",
  "jest-runtime",
  "jest-circus",
  "@jest/globals",
  "jest-mock",
  "jest-environment-node",
];

const PACKAGES = [
  { directory: "packages/App", config: "jest.config.json", environments: [] },
  // Common's suites run in jsdom (Tests/Utils/TimezoneEnvironment.js).
  {
    directory: "packages/Common",
    config: "jest.config.json",
    environments: ["jest-environment-jsdom"],
  },
  /*
   * ee's two projects: "server" in node, "ui" in Common's environment, which
   * loads Common's jsdom (checked above). Its config is a module: it derives
   * the ui project from Common's config when it loads.
   */
  { directory: "ee", config: "jest.config.js", environments: [] },
];

function readJson(file) {
  return JSON.parse(fs.readFileSync(path.join(REPO_ROOT, file), "utf8"));
}

/*
 * A package's jest config, as jest reads it: a JSON file, or a CommonJS
 * module's exports. With `projects`, as ee's has, workerIdleMemoryLimit is
 * read at the top level only, as every global option is.
 */
function readJestConfig(directory, file) {
  if (file.endsWith(".json")) {
    return readJson(`${directory}/${file}`);
  }
  return require(path.join(REPO_ROOT, directory, file));
}

// The major a version ("29.7.0") or a range of one ("^29.7.0") names.
function majorOf(version) {
  const match = /^[\^~>=v\s]*(\d+)\./.exec(version || "");
  return match ? Number(match[1]) : null;
}

const UNITS = {
  k: 1000,
  kb: 1000,
  kib: 1024,
  m: 1000 * 1000,
  mb: 1000 * 1000,
  mib: 1024 * 1024,
  g: 1000 * 1000 * 1000,
  gb: 1000 * 1000 * 1000,
  gib: 1024 * 1024 * 1024,
};

/*
 * A workerIdleMemoryLimit in bytes, read as jest-config reads it: a number
 * of bytes, or a number with a unit (k, kb, kib, m, mb, mib, g, gb, gib).
 * A share of the machine's memory - a number up to 1, or a percentage - is
 * null, and so is anything else.
 */
function limitInBytes(value) {
  if (typeof value === "number") {
    return value > 1 ? Math.floor(value) : null;
  }
  if (typeof value !== "string") {
    return null;
  }
  const match = /^(\d+(?:\.\d+)?)\s*([a-z%]*)$/i.exec(value.trim());
  if (!match) {
    return null;
  }
  const amount = Number(match[1]);
  const unit = match[2].toLowerCase();
  if (unit === "") {
    return amount > 1 ? Math.floor(amount) : null;
  }
  return UNITS[unit] ? Math.floor(amount * UNITS[unit]) : null;
}

// The heap ceiling, in bytes, a test script gives node: --max-old-space-size (MiB).
function heapCeilingOf(script) {
  const match = /--max-old-space-size=(\d+)/.exec(script || "");
  return match ? Number(match[1]) * 1024 * 1024 : null;
}

describe("workerIdleMemoryLimit's reading", () => {
  test("reads sizes as jest does", () => {
    expect(limitInBytes("2GiB")).toBe(2 * 1024 * 1024 * 1024);
    expect(limitInBytes("2048MiB")).toBe(2 * 1024 * 1024 * 1024);
    expect(limitInBytes("2GB")).toBe(2 * 1000 * 1000 * 1000);
    expect(limitInBytes("1.5g")).toBe(1.5 * 1000 * 1000 * 1000);
    expect(limitInBytes(2147483648)).toBe(2147483648);
    expect(limitInBytes("2147483648")).toBe(2147483648);
  });

  test("refuses a share of the machine's memory, and anything it cannot read", () => {
    expect(limitInBytes(0.5)).toBeNull();
    expect(limitInBytes("50%")).toBeNull();
    expect(limitInBytes("0.5")).toBeNull();
    expect(limitInBytes("2 lots")).toBeNull();
    expect(limitInBytes(undefined)).toBeNull();
  });

  test("reads the heap ceiling a script gives node", () => {
    expect(
      heapCeilingOf(
        "NODE_OPTIONS=--max-old-space-size=4096 node node_modules/.bin/jest",
      ),
    ).toBe(4096 * 1024 * 1024);
    expect(heapCeilingOf("node node_modules/.bin/jest")).toBeNull();
  });
});

describe.each(PACKAGES)(
  "$directory's jest",
  ({ directory, config: configFile, environments }) => {
    const manifest = readJson(`${directory}/package.json`);
    const lock = readJson(`${directory}/package-lock.json`).packages;
    const config = readJestConfig(directory, configFile);
    const script = (manifest.scripts || {}).test;
    const devDependencies = manifest.devDependencies || {};

    test("is jest 29 or later, as package.json asks, with ts-jest of the same major", () => {
      const jest = majorOf(devDependencies.jest);
      expect(jest).toBeGreaterThanOrEqual(FIRST_JEST_WITH_THE_LIMIT);
      expect({ "ts-jest": majorOf(devDependencies["ts-jest"]) }).toEqual({
        "ts-jest": jest,
      });
    });

    test("installs jest 29 or later, and every jest package a test runs on of the same major", () => {
      const jest = majorOf((lock["node_modules/jest"] || {}).version);
      expect(jest).toBeGreaterThanOrEqual(FIRST_JEST_WITH_THE_LIMIT);

      const installed = {};
      const expected = {};
      for (const name of [...JEST_PACKAGES, ...environments, "ts-jest"]) {
        installed[name] = majorOf((lock[`node_modules/${name}`] || {}).version);
        expected[name] = jest;
      }
      expect(installed).toEqual(expected);
    });

    test("restarts a worker whose heap is past a set size, leaving 2 GiB of its ceiling for the next file", () => {
      const ceiling = heapCeilingOf(script);
      const limit = limitInBytes(config.workerIdleMemoryLimit);

      expect({ ceiling: ceiling !== null, limit: limit !== null }).toEqual({
        ceiling: true,
        limit: true,
      });
      expect(limit).toBeLessThanOrEqual(ceiling - ROOM_FOR_ONE_FILE);
    });

    test("runs its tests on jest's worker pool, where the limit applies", () => {
      expect(script).toMatch(/(^|\s)--maxWorkers=\d+(\s|$)/);
      expect(script).not.toMatch(/(^|\s)(--runInBand|-i)(\s|$)/);
    });
  },
);
