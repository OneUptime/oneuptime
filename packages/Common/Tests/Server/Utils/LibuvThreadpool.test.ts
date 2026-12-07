import {
  describeThreadpoolSizing,
  getThreadpoolSize,
  getThreadpoolSizeForCpus,
  LIBUV_DEFAULT_THREADPOOL_SIZE,
  MAX_THREADPOOL_SIZE_FOR_CPUS,
  readThreadpoolSize,
  sizeThreadpool,
  ThreadpoolSizing,
} from "../../../Server/Utils/LibuvThreadpool";
import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import { spawnSync, SpawnSyncReturns } from "child_process";
import fs from "fs";
import os from "os";
import path from "path";
import ts from "typescript";

/*
 * libuv's threadpool, sized for the CPUs a process may use (#12172).
 *
 * zlib streams (every gzip request body), scrypt (every sign-in), async fs
 * and dns.lookup share libuv's threadpool, which has four threads unless
 * UV_THREADPOOL_SIZE says otherwise. libuv reads it once, when the pool is
 * first used, so the App's Index.ts imports SizeLibuvThreadpool before any
 * other module. These tests pin:
 *
 *   1. the size: twice the CPUs, from 4 to 64, an operator's
 *      UV_THREADPOOL_SIZE winning when it is a number of threads;
 *   2. that it takes effect: a node that imports the module first runs that
 *      many pool threads, counted in /proc, and one that uses the pool
 *      first does not (which is why the import must stay first);
 *   3. that the App and the Probe import it first, in the JavaScript their
 *      images compile, and that it imports nothing that could use the pool
 *      before it runs (#12536: a probe's Port and SSL Certificate checks,
 *      among others, look their hosts up on the pool).
 */

const PACKAGES: string = path.resolve(__dirname, "..", "..", "..", "..");
const UTILS: string = path.join(PACKAGES, "Common", "Server", "Utils");
const APP_ROOT: string = path.join(PACKAGES, "App");
const PROBE_ROOT: string = path.join(PACKAGES, "Probe");
const PRECOMPILED_SOURCE_MAPS: string = path.join(
  UTILS,
  "TsNode",
  "PrecompiledSourceMaps.js",
);

// A require() of a module named by a string.
const REQUIRE_CALL: RegExp = /require\(\s*"([^"]+)"\s*\)/gu;

/*
 * The options an image compiles a package with: the package's tsconfig, with
 * its ts-node overrides (CommonJS), as Precompile.js reads them for the
 * package and for Common.
 */
function compilerOptionsOf(root: string): ts.CompilerOptions {
  const file: string = path.join(root, "tsconfig.json");
  const parsed: {
    config?: {
      compilerOptions?: Record<string, unknown>;
      "ts-node"?: { compilerOptions?: Record<string, unknown> };
    };
  } = ts.parseConfigFileTextToJson(file, fs.readFileSync(file, "utf8")) as {
    config?: {
      compilerOptions?: Record<string, unknown>;
      "ts-node"?: { compilerOptions?: Record<string, unknown> };
    };
  };

  return ts.convertCompilerOptionsFromJson(
    {
      ...(parsed.config?.compilerOptions || {}),
      ...(parsed.config?.["ts-node"]?.compilerOptions || {}),
      sourceMap: false,
    },
    root,
  ).options;
}

// A file as the image of the package at `root` (the App's, by default) compiles it.
function compile(file: string, root: string = APP_ROOT): string {
  return ts.transpileModule(fs.readFileSync(file, "utf8"), {
    compilerOptions: compilerOptionsOf(root),
    fileName: file,
  }).outputText;
}

// The modules a compiled file requires, in the order it requires them.
function requiresOf(file: string, root: string = APP_ROOT): Array<string> {
  const required: Array<string> = [];

  for (const match of compile(file, root).matchAll(REQUIRE_CALL)) {
    required.push(match[1] as string);
  }

  return required;
}

describe("how many threads a UV_THREADPOOL_SIZE asks for", () => {
  test.each([
    [undefined, null],
    ["", null],
    ["   ", null],
    ["abc", null],
    ["0", null],
    ["-1", null],
    ["-3", null],
    ["1", 1],
    ["6", 6],
    [" 8 ", 8],
    ["16", 16],
    ["12threads", 12],
    ["1024", 1024],
    ["5000", 1024],
  ])("%p: %p", (value: string | undefined, threads: number | null) => {
    expect(readThreadpoolSize(value)).toBe(threads);
  });

  test("the pool a process runs: four when it asks for none", () => {
    expect(getThreadpoolSize(undefined)).toBe(LIBUV_DEFAULT_THREADPOOL_SIZE);
    expect(getThreadpoolSize("abc")).toBe(LIBUV_DEFAULT_THREADPOOL_SIZE);
    expect(getThreadpoolSize("0")).toBe(LIBUV_DEFAULT_THREADPOOL_SIZE);
    expect(getThreadpoolSize("12")).toBe(12);
    expect(getThreadpoolSize("5000")).toBe(1024);
  });
});

describe("the pool for a number of CPUs", () => {
  test.each([
    [1, 4],
    [2, 4],
    [3, 6],
    [4, 8],
    [6, 12],
    [8, 16],
    [16, 32],
    [32, 64],
    [33, 64],
    [128, 64],
  ])("%i CPUs: %i threads", (cpus: number, threads: number) => {
    expect(getThreadpoolSizeForCpus(cpus)).toBe(threads);
  });

  test("never less than libuv's four, nor more than 64", () => {
    for (let cpus: number = 1; cpus <= 256; cpus++) {
      const threads: number = getThreadpoolSizeForCpus(cpus);

      expect(threads).toBeGreaterThanOrEqual(LIBUV_DEFAULT_THREADPOOL_SIZE);
      expect(threads).toBeLessThanOrEqual(MAX_THREADPOOL_SIZE_FOR_CPUS);
    }
  });

  test.each([0, -1, 0.5, Number.NaN, Number.POSITIVE_INFINITY])(
    "a CPU count that is no count (%p) gets libuv's four",
    (cpus: number) => {
      expect(getThreadpoolSizeForCpus(cpus)).toBe(4);
    },
  );

  test("a fraction of a CPU counts as the CPUs it covers in full", () => {
    expect(getThreadpoolSizeForCpus(2.9)).toBe(4);
    expect(getThreadpoolSizeForCpus(3.5)).toBe(6);
  });
});

describe("sizeThreadpool", () => {
  test("sizes the pool for the CPUs when nothing asks for a size", () => {
    const env: Record<string, string | undefined> = { OTHER: "kept" };

    const sizing: ThreadpoolSizing = sizeThreadpool(env, 8);

    expect(sizing).toEqual({
      size: 16,
      cpus: 8,
      setBy: "cpus",
      replacedValue: undefined,
    });
    expect(env).toEqual({ OTHER: "kept", UV_THREADPOOL_SIZE: "16" });
  });

  test.each([
    ["6", 6, "6"],
    ["2", 2, "2"],
    [" 12 ", 12, "12"],
    ["5000", 1024, "1024"],
  ])(
    "an operator's %p wins, whatever the CPUs",
    (asked: string, size: number, written: string) => {
      const env: Record<string, string | undefined> = {
        UV_THREADPOOL_SIZE: asked,
      };

      const sizing: ThreadpoolSizing = sizeThreadpool(env, 32);

      expect(sizing).toEqual({
        size: size,
        cpus: 32,
        setBy: "operator",
        replacedValue: undefined,
      });
      // As libuv reads it: the same number of threads.
      expect(env["UV_THREADPOOL_SIZE"]).toBe(written);
    },
  );

  test.each(["abc", "", "   ", "0", "-1"])(
    "an operator's %p, which libuv would read as 1 or 1024 threads, is replaced with the size for the CPUs",
    (asked: string) => {
      const env: Record<string, string | undefined> = {
        UV_THREADPOOL_SIZE: asked,
      };

      const sizing: ThreadpoolSizing = sizeThreadpool(env, 4);

      expect(sizing).toEqual({
        size: 8,
        cpus: 4,
        setBy: "cpus",
        replacedValue: asked,
      });
      expect(env["UV_THREADPOOL_SIZE"]).toBe("8");
    },
  );

  test("the pool it writes is the pool the process then reports", () => {
    const env: Record<string, string | undefined> = {};

    const sizing: ThreadpoolSizing = sizeThreadpool(env, 3);

    expect(getThreadpoolSize(env["UV_THREADPOOL_SIZE"])).toBe(sizing.size);
  });
});

describe("the line a process logs when it starts", () => {
  test("names the threads and the CPUs, and how to override them", () => {
    expect(describeThreadpoolSizing({ size: 16, cpus: 8, setBy: "cpus" })).toBe(
      "libuv threadpool: 16 threads for the 8 CPUs this process may use (UV_THREADPOOL_SIZE overrides it).",
    );
    expect(describeThreadpoolSizing({ size: 4, cpus: 1, setBy: "cpus" })).toBe(
      "libuv threadpool: 4 threads for the 1 CPU this process may use (UV_THREADPOOL_SIZE overrides it).",
    );
  });

  test("says when an operator chose the size", () => {
    expect(
      describeThreadpoolSizing({ size: 6, cpus: 8, setBy: "operator" }),
    ).toBe(
      "libuv threadpool: 6 threads, as UV_THREADPOOL_SIZE asks (this process may use 8 CPUs).",
    );
  });

  test("says when it replaced a UV_THREADPOOL_SIZE that was no number of threads", () => {
    expect(
      describeThreadpoolSizing(sizeThreadpool({ UV_THREADPOOL_SIZE: "x" }, 2)),
    ).toBe(
      'libuv threadpool: 4 threads for the 2 CPUs this process may use (UV_THREADPOOL_SIZE overrides it). UV_THREADPOOL_SIZE="x" is not a number of threads, so it was replaced.',
    );
  });
});

describe("the App and the Probe size the pool before anything uses it", () => {
  test("the App's Index.ts requires SizeLibuvThreadpool before any other module, in the JavaScript its image compiles", () => {
    const required: Array<string> = requiresOf(path.join(APP_ROOT, "Index.ts"));

    expect(required.length).toBeGreaterThan(10);
    expect(required[0]).toBe("Common/Server/Utils/SizeLibuvThreadpool");
  });

  /*
   * #12536: every HTTP, website, port and API check that names a host looks
   * it up with dns.lookup, which holds a pool thread until the resolver
   * answers. On Node's four threads, four slow lookups held every other
   * check's lookup, file read and compressed response.
   */
  test("the Probe's Index.ts requires SizeLibuvThreadpool before any other module, in the JavaScript its image compiles", () => {
    const required: Array<string> = requiresOf(
      path.join(PROBE_ROOT, "Index.ts"),
      PROBE_ROOT,
    );

    expect(required.length).toBeGreaterThan(10);
    expect(required[0]).toBe("Common/Server/Utils/SizeLibuvThreadpool");
  });

  test("each logs the size it chose when it starts", () => {
    for (const root of [APP_ROOT, PROBE_ROOT]) {
      expect(fs.readFileSync(path.join(root, "Index.ts"), "utf8")).toContain(
        "logger.info(describeThreadpoolSizing(ThreadpoolSizing));",
      );
    }
  });

  test("the sizing modules require nothing that could use the pool: os, and each other", () => {
    expect(requiresOf(path.join(UTILS, "SizeLibuvThreadpool.ts"))).toEqual([
      "./LibuvThreadpool",
      "os",
    ]);
    expect(requiresOf(path.join(UTILS, "LibuvThreadpool.ts"))).toEqual([]);
  });
});

/*
 * Each case runs in a node of its own, started as an image starts a server
 * (PrecompiledSourceMaps.js first), on the sizing modules compiled as the
 * image compiles them. The probe uses the pool once (an fs.stat), then
 * counts the pool's threads: libuv names them "libuv-worker", and starts
 * them all at its first use. /proc is Linux's, as the images are.
 */
const PROBE: string = [
  '"use strict";',
  "const mode = process.argv[2];",
  "let sizing = null;",
  'if (mode === "sized") {',
  '  sizing = require("./SizeLibuvThreadpool").default;',
  "}",
  'if (mode === "written") {',
  '  sizing = require("./LibuvThreadpool").sizeThreadpool(',
  "    process.env,",
  "    Number(process.argv[3]),",
  "  );",
  "}",
  'const fs = require("fs");',
  'const os = require("os");',
  'if (mode === "late") {',
  "  // The pool's first use, before the sizing.",
  "  fs.stat(__filename, () => {});",
  '  sizing = require("./LibuvThreadpool").sizeThreadpool(',
  "    process.env,",
  "    Number(process.argv[3]),",
  "  );",
  "}",
  "fs.stat(__filename, () => {",
  "  let threads = 0;",
  '  for (const task of fs.readdirSync("/proc/self/task")) {',
  "    try {",
  "      const name = fs",
  '        .readFileSync(`/proc/self/task/${task}/comm`, "utf8")',
  "        .trim();",
  '      if (name === "libuv-worker") {',
  "        threads++;",
  "      }",
  "    } catch {",
  "      // A thread that ended while being read.",
  "    }",
  "  }",
  "  process.stdout.write(",
  "    JSON.stringify({",
  "      threads: threads,",
  "      cpus: os.availableParallelism(),",
  "      sizing: sizing,",
  "    }),",
  "  );",
  "});",
  "",
].join("\n");

interface ProbeResult {
  threads: number;
  cpus: number;
  sizing: ThreadpoolSizing | null;
}

const describeOnLinux: typeof describe.skip =
  process.platform === "linux" ? describe : describe.skip;

describeOnLinux("in a node, as the App's image starts it", () => {
  let directory: string = "";

  beforeAll(() => {
    directory = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-threadpool-"));

    for (const name of ["LibuvThreadpool", "SizeLibuvThreadpool"]) {
      fs.writeFileSync(
        path.join(directory, `${name}.js`),
        compile(path.join(UTILS, `${name}.ts`)),
      );
    }

    fs.writeFileSync(path.join(directory, "probe.js"), PROBE);
  });

  afterAll(() => {
    fs.rmSync(directory, { recursive: true, force: true });
  });

  function probe(
    args: Array<string>,
    threadpoolSize?: string | undefined,
  ): ProbeResult {
    const env: NodeJS.ProcessEnv = { ...process.env };
    delete env["UV_THREADPOOL_SIZE"];

    if (threadpoolSize !== undefined) {
      env["UV_THREADPOOL_SIZE"] = threadpoolSize;
    }

    const run: SpawnSyncReturns<string> = spawnSync(
      process.execPath,
      ["--require", PRECOMPILED_SOURCE_MAPS, "probe.js", ...args],
      { cwd: directory, env: env, encoding: "utf8", timeout: 60000 },
    );

    if (run.status !== 0) {
      throw new Error(
        `The probe exited with ${run.status} (${run.signal}): ${run.stderr}`,
      );
    }

    const result: ProbeResult = JSON.parse(run.stdout) as ProbeResult;

    // libuv names its threads "libuv-worker": none would mean it no longer does.
    expect(result.threads).toBeGreaterThan(0);

    return result;
  }

  test("without the sizing: libuv's four", () => {
    expect(probe(["none"]).threads).toBe(4);
  });

  test("importing SizeLibuvThreadpool first: twice the CPUs the process may use, from 4 to 64", () => {
    const result: ProbeResult = probe(["sized"]);

    expect(result.threads).toBe(getThreadpoolSizeForCpus(result.cpus));
    expect(result.sizing).toEqual({
      size: result.threads,
      cpus: result.cpus,
      setBy: "cpus",
    });
  });

  test("a size written into the process's environment before the pool's first use is the size libuv starts, whatever this machine's CPUs", () => {
    // 5 CPUs: 10 threads, which neither libuv's default nor this machine gives.
    const result: ProbeResult = probe(["written", "5"]);

    expect(result.threads).toBe(10);
    expect(result.sizing?.size).toBe(10);
  });

  test("an operator's UV_THREADPOOL_SIZE wins", () => {
    const result: ProbeResult = probe(["sized"], "6");

    expect(result.threads).toBe(6);
    expect(result.sizing).toEqual({
      size: 6,
      cpus: result.cpus,
      setBy: "operator",
    });
  });

  test("an operator's UV_THREADPOOL_SIZE that is no number of threads is replaced, where libuv alone would run one thread", () => {
    expect(probe(["none"], "abc").threads).toBe(1);

    const result: ProbeResult = probe(["sized"], "abc");

    expect(result.threads).toBe(getThreadpoolSizeForCpus(result.cpus));
    expect(result.sizing).toEqual({
      size: result.threads,
      cpus: result.cpus,
      setBy: "cpus",
      replacedValue: "abc",
    });
  });

  test("after the pool's first use, sizing it changes nothing: why it is imported first", () => {
    const result: ProbeResult = probe(["late", "5"]);

    expect(result.threads).toBe(4);
    // The sizing ran, too late: 10 threads, had it come first (see above).
    expect(result.sizing?.size).toBe(10);
  });
});
