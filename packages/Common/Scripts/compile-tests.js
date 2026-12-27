#!/usr/bin/env node

/*
 * `npm run compile-tests`: type-checks every Common test, the program of
 * ../tsconfig.tests.json, in parts, one tsc after another. The compile-common
 * job of the Compile workflow runs it. Given tests, it checks only those:
 *
 *   npm run compile-tests -- Tests/UI/Some.test.tsx Tests/Types/Other.test.ts
 *
 * Why parts. tsc keeps every file it has read, and every type it has built,
 * until it exits, and the tests as one program need more than the 8 GiB heap
 * a tsc gets here, on a machine of 16 GB. But every part reads and checks
 * the sources its tests share with the others' again, which is most of its
 * time, so few large parts are done sooner than many small ones.
 *
 * So the tests are cut, in the order of their paths, into as few parts as
 * hold at most FILES_PER_PART each. Nobody draws the lines, a test cannot be
 * left out, and the parts become more as the tests do. FILES_PER_PART says
 * what it was measured at.
 *
 * Every part runs even when an earlier one fails, so one run reports every
 * error. After each, and in a table at the end, this prints how much of its
 * heap the part used, which tsc's --diagnostics says: a part past WARN_AT of
 * it gets a warning, and one that ran out of it is reported as that and not
 * as a type error, each by name (as GitHub annotations in CI). The answer to
 * both is a smaller FILES_PER_PART.
 *
 * Any other argument goes to every tsc, as in
 * `npm run compile-tests -- --extendedDiagnostics`.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawn } = require("child_process");
const ts = require("typescript");

const COMMON_DIRECTORY = path.resolve(__dirname, "..");
const WHOLE_PROGRAM = path.join(COMMON_DIRECTORY, "tsconfig.tests.json");
const TESTS_DIRECTORY = path.join(COMMON_DIRECTORY, "Tests") + path.sep;
// jest runs it before every test file, so the global types it brings in belong to every part.
const JEST_SETUP = path.join(TESTS_DIRECTORY, "jest.setup.ts");
/*
 * The tests a part holds at most. Measured on GitHub's runners on 2026-12-27,
 * over 8,680 tests:
 *
 *    600: 15 parts, the largest with 6.1 GiB of its heap (76%)
 *    800: 11 parts, 6.6 GiB (82%)
 *   1000:  9 parts, 7.2 GiB (90%)
 *
 * A part more takes about 40 seconds more. 600 leaves what the tests import
 * room to grow.
 */
const FILES_PER_PART = 600;
// A part's heap. Node's own default, about 4 GB, is too small.
const HEAP_MB = 8192;
// The share of HEAP_MB past which a part is warned about.
const WARN_AT = 0.85;
const TSC = require.resolve("typescript/bin/tsc");

// The files a tsconfig names, as tsc reads them.
const rootFilesOf = (config) => {
  const problems = [];
  const parsed = ts.getParsedCommandLineOfConfigFile(
    config,
    {},
    {
      ...ts.sys,
      onUnRecoverableConfigFileDiagnostic: (problem) => {
        problems.push(problem);
      },
    },
  );

  problems.push(...(parsed ? parsed.errors : []));

  if (problems.length > 0) {
    throw new Error(
      `could not read ${config}: ${problems
        .map((problem) => {
          return ts.flattenDiagnosticMessageText(problem.messageText, "\n");
        })
        .join("\n")}`,
    );
  }

  return parsed.fileNames.map((file) => {
    return path.resolve(file);
  });
};

// Cuts a list, in its order, into as few parts as hold at most `most` each, all of the same size but for one.
const cut = (list, most) => {
  const count = Math.ceil(list.length / most);

  return Array.from({ length: count }, (_, index) => {
    return list.slice(
      Math.floor((index * list.length) / count),
      Math.floor(((index + 1) * list.length) / count),
    );
  });
};

/*
 * The parts of the whole program, or of the tests named: each with a name
 * and its files. What is no test (Common's global types, jest's setup) is in
 * every part.
 */
const partsOf = (rootFiles, { named = [], most = FILES_PER_PART } = {}) => {
  const isTest = (file) => {
    return file.startsWith(TESTS_DIRECTORY) && file !== JEST_SETUP;
  };
  const inEveryPart = rootFiles.filter((file) => {
    return !isTest(file);
  });
  const tests = rootFiles.filter(isTest).sort();
  const unknown = named.filter((file) => {
    return !tests.includes(file);
  });

  if (unknown.length > 0) {
    throw new Error(
      `no Common test: ${unknown.join(", ")}. Name tests by their paths, from packages/Common.`,
    );
  }

  const parts = cut(named.length > 0 ? named : tests, most);

  return parts.map((files, index) => {
    const [first, last] = [files[0], files[files.length - 1]].map((file) => {
      return path.relative(COMMON_DIRECTORY, file);
    });

    return {
      name: `part ${index + 1} of ${parts.length}`,
      holds:
        files.length === 1
          ? first
          : `${files.length} files, ${first} to ${last}`,
      files: [...files, ...inEveryPart],
    };
  });
};

/*
 * Writes a part's tsconfig, which changes nothing of the whole program's but
 * which files it holds, so a test is held to the same rules in any part.
 */
const writeProject = (directory, { name, files }) => {
  const project = path.join(directory, `${name.replace(/ /g, "-")}.json`);

  fs.writeFileSync(
    project,
    JSON.stringify({ extends: WHOLE_PROGRAM, files, include: [] }),
  );

  return project;
};

/*
 * tsc's --diagnostics line "Memory used:  6123456K": its heap in use when the
 * check ended, in thousands of bytes (statisticValue in tsc).
 */
const MEMORY_USED_LINE = /^Memory used:\s+(\d+)K\s*$/;
const BYTES_PER_MIB = 1024 * 1024;
const BYTES_PER_GIB = 1024 * BYTES_PER_MIB;

// The bytes a line of tsc's output says were used, or null when it is not that line.
const memoryUsedOf = (line) => {
  const match = MEMORY_USED_LINE.exec(line);

  return match ? Number(match[1]) * 1000 : null;
};

const gibibytes = (bytes) => {
  return `${(bytes / BYTES_PER_GIB).toFixed(2)} GiB`;
};

const heapOf = (heapMb) => {
  return `${Number((heapMb / 1024).toFixed(2))} GiB`;
};

const percentOf = (bytes, heapMb) => {
  return Math.round((bytes / (heapMb * BYTES_PER_MIB)) * 100);
};

// Whether the arguments given already have tsc report its statistics.
const reportsStatistics = (args) => {
  return args.some((arg) => {
    return /^--(?:extended)?diagnostics$/i.test(arg);
  });
};

/*
 * Type-checks one part: tsc with the part's heap, its output passed on as
 * it comes and read for "Memory used". Resolves to what happened.
 */
const runPart = ({ part, tsc, heapMb, args, cwd, env, stdout }) => {
  return new Promise((resolve) => {
    let memoryUsed = null;
    let partialLine = "";
    const readLine = (line) => {
      const bytes = memoryUsedOf(line.replace(/\r$/, ""));

      if (bytes !== null) {
        memoryUsed = bytes;
      }
    };
    const child = spawn(
      process.execPath,
      [
        `--max-old-space-size=${heapMb}`,
        tsc,
        "-p",
        part.project,
        ...(reportsStatistics(args) ? [] : ["--diagnostics"]),
        ...args,
      ],
      { cwd: cwd, env: env, stdio: ["ignore", "pipe", "inherit"] },
    );

    child.stdout.on("data", (chunk) => {
      stdout.write(chunk);

      const lines = (partialLine + chunk.toString("utf8")).split("\n");

      partialLine = lines.pop();
      lines.forEach(readLine);
    });

    child.on("error", (error) => {
      resolve({ part, status: null, signal: null, error, memoryUsed });
    });

    child.on("close", (status, signal) => {
      readLine(partialLine);
      resolve({ part, status, signal, error: null, memoryUsed });
    });
  });
};

/*
 * What to say about a part that ran: its result and its memory on one line,
 * and a warning or an error of its own when it is near its heap or ran out
 * of it - as GitHub annotations when `annotate`, so the job's summary names
 * the part. Returns the lines and whether the part failed.
 */
const reportPart = (result, { heapMb, warnAt, annotate }) => {
  const { status, signal, error, memoryUsed } = result;
  const part = result.part.name;
  const heap = heapOf(heapMb);
  const lines = [];
  const say = (level, title, message) => {
    lines.push(
      annotate
        ? `::${level} title=${title}::${message}`
        : `compile-tests: ${level}: ${message}`,
    );
  };
  const used =
    memoryUsed === null
      ? "tsc did not say how much memory it used"
      : `it used ${gibibytes(memoryUsed)} of its ${heap} heap (${percentOf(memoryUsed, heapMb)}%)`;
  const splitIt =
    "lower FILES_PER_PART in packages/Common/Scripts/compile-tests.js";
  /*
   * V8 aborts (SIGABRT, or 134 through a shell) when it reaches its heap
   * limit; the kernel kills (SIGKILL) a process when the runner runs out.
   */
  const outOfMemory =
    signal === "SIGABRT" || signal === "SIGKILL" || status === 134;

  if (error) {
    lines.push(`compile-tests: ${part} did not run: ${error.message}`);

    return { failed: true, lines };
  }

  if (outOfMemory) {
    const how =
      signal === "SIGKILL"
        ? "was killed (SIGKILL), most likely because the machine ran out of memory,"
        : `ran out of its ${heap} heap (${signal ? `killed by ${signal}` : `exit code ${status}`})`;

    lines.push(
      `compile-tests: ${part} ${how} before it finished type-checking: that is not a type error in its tests`,
    );
    say(
      "error",
      `${part} ran out of memory`,
      `${part} ${how} before it finished type-checking, so its tests were not checked: ${splitIt}.`,
    );

    return { failed: true, lines };
  }

  let failed = true;

  if (signal) {
    lines.push(
      `compile-tests: ${part} was stopped by ${signal} before it finished type-checking`,
    );
  } else if (status !== 0) {
    lines.push(
      `compile-tests: ${part} does not type-check (exit code ${status}; tsc says why above); ${used}`,
    );
  } else {
    failed = false;
    lines.push(`compile-tests: ${part} type-checks; ${used}`);
  }

  if (memoryUsed !== null && memoryUsed > warnAt * heapMb * BYTES_PER_MIB) {
    say(
      "warning",
      `${part} is near its heap`,
      `${part} used ${gibibytes(memoryUsed)} of its ${heap} heap (${percentOf(memoryUsed, heapMb)}%, past ${Math.round(warnAt * 100)}%): ${splitIt}, before it runs out.`,
    );
  }

  return { failed, lines };
};

// The table after every part has run: each one's memory, and its share of the heap.
const memoryTable = (results, { heapMb }) => {
  const width = Math.max(
    0,
    ...results.map((result) => {
      return result.part.name.length;
    }),
  );

  return [
    `compile-tests: memory each part used, of its ${heapOf(heapMb)} heap:`,
    ...results.map((result) => {
      const memory =
        result.memoryUsed === null
          ? "not reported"
          : `${gibibytes(result.memoryUsed).padStart(9)} ${`${percentOf(result.memoryUsed, heapMb)}%`.padStart(4)}`;

      return `  ${result.part.name.padEnd(width)}  ${memory}`;
    }),
  ];
};

/*
 * Runs every part, one after another, even after one fails, so one run
 * reports every error, and says what each did. Resolves to whether any
 * failed, and each part's result.
 */
const runParts = async ({
  parts,
  tsc = TSC,
  heapMb = HEAP_MB,
  warnAt = WARN_AT,
  args = [],
  cwd = COMMON_DIRECTORY,
  env = process.env,
  stdout = process.stdout,
  log = console.log,
}) => {
  const annotate = env.GITHUB_ACTIONS === "true";
  const results = [];
  const failedParts = [];

  for (const part of parts) {
    log(`compile-tests: type-checking ${part.name}: ${part.holds}`);

    const result = await runPart({
      part,
      tsc,
      heapMb,
      args,
      cwd,
      env,
      stdout,
    });
    const report = reportPart(result, { heapMb, warnAt, annotate });

    results.push(result);
    report.lines.forEach((line) => {
      log(line);
    });

    if (report.failed) {
      failedParts.push(part.name);
    }
  }

  memoryTable(results, { heapMb }).forEach((line) => {
    log(line);
  });

  if (failedParts.length > 0) {
    log(`compile-tests: failed: ${failedParts.join(", ")}`);
  }

  return { failed: failedParts.length > 0, results };
};

const main = async () => {
  const given = process.argv.slice(2);
  const isTest = (argument) => {
    return /\.tsx?$/.test(argument);
  };
  const parts = partsOf(rootFilesOf(WHOLE_PROGRAM), {
    named: given.filter(isTest).map((file) => {
      return path.resolve(file);
    }),
  });
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "compile-tests-"));

  try {
    const { failed } = await runParts({
      parts: parts.map((part) => {
        return { ...part, project: writeProject(directory, part) };
      }),
      args: given.filter((argument) => {
        return !isTest(argument);
      }),
    });

    if (failed) {
      process.exitCode = 1;
    } else {
      console.log("compile-tests: every part type-checks");
    }
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
};

module.exports = {
  FILES_PER_PART,
  HEAP_MB,
  WARN_AT,
  WHOLE_PROGRAM,
  cut,
  memoryTable,
  memoryUsedOf,
  partsOf,
  reportPart,
  rootFilesOf,
  runParts,
  writeProject,
};

if (require.main === module) {
  main().catch((error) => {
    console.error(`compile-tests: ${error.message}`);
    process.exitCode = 1;
  });
}
