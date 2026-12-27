import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import childProcess from "child_process";
import fs from "fs";
import os from "os";
import path from "path";
import ts from "typescript";

/*
 * Scripts/compile-tests.js cuts Common's tests into parts by itself. These
 * hold what that promises: every test is checked, once, by the rules of the
 * whole program, in as few parts as hold FILES_PER_PART each; and given
 * tests, it checks only those. CompileTestsReport.test.ts holds what it says
 * of the parts it ran.
 */

const COMMON: string = path.resolve(__dirname, "..", "..");
const SCRIPT: string = path.join(COMMON, "Scripts", "compile-tests.js");
const TESTS: string = path.join(COMMON, "Tests") + path.sep;
const JEST_SETUP: string = path.join(TESTS, "jest.setup.ts");
const SMALL_TEST: string = path.join("Tests", "Types", "Color.test.ts");

interface Part {
  name: string;
  holds: string;
  files: Array<string>;
}

// What an expression over the script's functions is, in a node of its own: the script is plain JavaScript.
function inScript<T>(expression: string): T {
  const run: childProcess.SpawnSyncReturns<string> = childProcess.spawnSync(
    process.execPath,
    [
      "-e",
      `const script = require(${JSON.stringify(SCRIPT)}); process.stdout.write(JSON.stringify(${expression}));`,
    ],
    { cwd: COMMON, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
  );

  expect(run.stderr).toBe("");

  return JSON.parse(run.stdout) as T;
}

function runScript(args: Array<string>): childProcess.SpawnSyncReturns<string> {
  return childProcess.spawnSync(process.execPath, [SCRIPT, ...args], {
    cwd: COMMON,
    encoding: "utf8",
    env: { ...process.env, GITHUB_ACTIONS: "" },
  });
}

describe("a list is cut into as few parts as hold so many each", () => {
  test.each([
    [0, 700, []],
    [1, 700, [1]],
    [700, 700, [700]],
    [701, 700, [350, 351]],
    [1400, 700, [700, 700]],
    [1401, 700, [467, 467, 467]],
    [5, 2, [1, 2, 2]],
    [3, 1, [1, 1, 1]],
  ])(
    "%i files, at most %i in a part",
    (length: number, most: number, sizes: Array<number>) => {
      const parts: Array<Array<number>> = inScript(
        `script.cut(Array.from({ length: ${length} }, (_, index) => index), ${most})`,
      );

      expect(
        parts.map((part: Array<number>) => {
          return part.length;
        }),
      ).toEqual(sizes);
      // Each once, in their order.
      expect(parts.flat()).toEqual([...Array(length).keys()]);
    },
  );
});

describe("the parts of Common's tests", () => {
  let rootFiles: Array<string> = [];
  let parts: Array<Part> = [];
  let most: number = 0;

  const isTest: (file: string) => boolean = (file: string): boolean => {
    return file.startsWith(TESTS) && file !== JEST_SETUP;
  };

  beforeAll(() => {
    ({ rootFiles, parts, most } = inScript<{
      rootFiles: Array<string>;
      parts: Array<Part>;
      most: number;
    }>(
      "(() => { const rootFiles = script.rootFilesOf(script.WHOLE_PROGRAM); return { rootFiles, parts: script.partsOf(rootFiles), most: script.FILES_PER_PART }; })()",
    ));
  });

  test("hold every test of the whole program once", () => {
    const tests: Array<string> = rootFiles.filter(isTest).sort();

    // If none were read, this would pass by checking nothing.
    expect(tests.length).toBeGreaterThan(5000);
    expect(
      parts
        .flatMap((part: Part) => {
          return part.files;
        })
        .filter(isTest),
    ).toEqual(tests);
    expect(parts).toHaveLength(Math.ceil(tests.length / most));
  });

  test("each hold jest's setup and Common's global types too, which no test imports", () => {
    const shared: Array<string> = rootFiles.filter((file: string) => {
      return !isTest(file);
    });

    expect(shared).toEqual(
      expect.arrayContaining([
        JEST_SETUP,
        path.join(COMMON, "UI", "index.d.ts"),
      ]),
    );

    for (const part of parts) {
      expect([
        part.name,
        part.files.filter((file: string) => {
          return !isTest(file);
        }),
      ]).toEqual([part.name, shared]);
    }
  });

  test("say what they hold, so a part that fails can be found", () => {
    const first: Part = parts[0]!;

    expect(first.name).toBe(`part 1 of ${parts.length}`);
    expect(first.holds).toMatch(
      /^\d+ files, Tests\/\S+\.tsx? to Tests\/\S+\.tsx?$/,
    );
  });
});

describe("a part's tsconfig", () => {
  let directory: string = "";

  beforeAll(() => {
    directory = fs.mkdtempSync(path.join(os.tmpdir(), "compile-tests-parts-"));
  });

  afterAll(() => {
    fs.rmSync(directory, { recursive: true, force: true });
  });

  function read(config: string): ts.ParsedCommandLine {
    return ts.getParsedCommandLineOfConfigFile(config, undefined, {
      ...ts.sys,
      onUnRecoverableConfigFileDiagnostic: (problem: ts.Diagnostic) => {
        throw new Error(String(problem.messageText));
      },
    })!;
  }

  test("holds the part's files and nothing else, by the rules of the whole program", () => {
    const { project, files } = inScript<{
      project: string;
      files: Array<string>;
    }>(
      `(() => { const [part] = script.partsOf(script.rootFilesOf(script.WHOLE_PROGRAM), { most: 3 }); return { files: part.files, project: script.writeProject(${JSON.stringify(directory)}, part) }; })()`,
    );
    const part: ts.ParsedCommandLine = read(project);
    const whole: ts.ParsedCommandLine = read(
      path.join(COMMON, "tsconfig.tests.json"),
    );

    expect(part.errors).toEqual([]);
    expect([...part.fileNames].sort()).toEqual([...files].sort());
    expect(part.options.strict).toBe(true);
    expect({ ...part.options, configFilePath: "" }).toEqual({
      ...whole.options,
      configFilePath: "",
    });
  });
});

describe("given tests", () => {
  test("it checks only those", () => {
    const run: childProcess.SpawnSyncReturns<string> = runScript([SMALL_TEST]);

    expect(run.stderr).toBe("");
    expect(run.stdout).toContain(
      `compile-tests: type-checking part 1 of 1: ${SMALL_TEST}\n`,
    );
    expect(run.stdout).toContain("compile-tests: every part type-checks");
    expect(run.status).toBe(0);
  });

  test("a name that is no test of Common's is refused before anything runs", () => {
    const run: childProcess.SpawnSyncReturns<string> = runScript([
      SMALL_TEST,
      "Tests/Types/NoSuch.test.ts",
    ]);

    expect(run.stderr).toBe(
      `compile-tests: no Common test: ${path.join(TESTS, "Types/NoSuch.test.ts")}. Name tests by their paths, from packages/Common.\n`,
    );
    expect(run.stdout).toBe("");
    expect(run.status).toBe(1);
  });
});
