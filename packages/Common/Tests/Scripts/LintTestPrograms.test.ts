import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * ESLint lints every Common test inside the program of the nearest
 * tsconfig.json that includes it (projectService in eslint.config.js), one
 * ESLint process per program (Scripts/Lint/LintByProject.js), each with a
 * 12 GB heap. One program of every Common test outgrew that heap on
 * 2026-10-27: 7,996 files, killed after 916 s, and most of the memory was the
 * program itself - linting 798 of its files peaked at 9.9 GB.
 *
 * So the larger folders of Tests have a tsconfig.json of their own, and each
 * program holds only the sources its own tests reach. These checks keep it
 * so: a test is linted in the program of its folder, and no program holds
 * more than 6,000 files. Past that, give a folder in it a tsconfig.json of
 * its own, as Tests/App has, before ESLint runs out of memory again.
 */

const COMMON: string = path.resolve(__dirname, "..", "..");
const WHOLE_PROGRAM: string = path.join(COMMON, "tsconfig.tests.json");
const MAX_FILES_PER_PROGRAM: number = 6000;

const rootFilesByConfig: Map<string, Set<string>> = new Map();

// The root files of a tsconfig, as TypeScript reads them.
function rootFilesOf(configPath: string): Set<string> {
  const cached: Set<string> | undefined = rootFilesByConfig.get(configPath);

  if (cached) {
    return cached;
  }

  const problems: Array<ts.Diagnostic> = [];
  const parsed: ts.ParsedCommandLine | undefined =
    ts.getParsedCommandLineOfConfigFile(configPath, undefined, {
      ...ts.sys,
      onUnRecoverableConfigFileDiagnostic: (diagnostic: ts.Diagnostic) => {
        problems.push(diagnostic);
      },
    });

  expect([configPath, problems.length, parsed?.errors.length]).toEqual([
    configPath,
    0,
    0,
  ]);

  const files: Set<string> = new Set(
    parsed!.fileNames.map((fileName: string) => {
      return path.resolve(fileName);
    }),
  );
  rootFilesByConfig.set(configPath, files);

  return files;
}

// The tsconfig.json of the nearest folder that has one.
function nearestConfig(file: string): string {
  let directory: string = path.dirname(file);

  while (!fs.existsSync(path.join(directory, "tsconfig.json"))) {
    directory = path.dirname(directory);
  }

  return path.join(directory, "tsconfig.json");
}

function nameOf(file: string): string {
  return path.relative(COMMON, file);
}

describe("Common tests are linted in the program of their folder", () => {
  const tests: Array<string> = [...rootFilesOf(WHOLE_PROGRAM)].filter(
    (file: string) => {
      return file.startsWith(path.join(COMMON, "Tests") + path.sep);
    },
  );
  const programs: Array<string> = [...new Set(tests.map(nearestConfig))];

  test("the tests and their programs were found (the checks below are not vacuous)", () => {
    expect(tests.length).toBeGreaterThan(5000);
    expect(programs.map(nameOf)).toEqual(
      expect.arrayContaining([
        path.join("Tests", "tsconfig.json"),
        path.join("Tests", "App", "tsconfig.json"),
      ]),
    );
  });

  test("the tsconfig.json nearest to a test includes it, so ESLint does not take a larger program for it", () => {
    expect(
      tests
        .filter((file: string) => {
          return !rootFilesOf(nearestConfig(file)).has(file);
        })
        .map(nameOf),
    ).toEqual([]);
  });

  test.each(programs.map(nameOf))(
    "%s holds at most 6,000 files: split it before ESLint runs out of memory",
    (program: string) => {
      expect(rootFilesOf(path.join(COMMON, program)).size).toBeLessThanOrEqual(
        MAX_FILES_PER_PROGRAM,
      );
    },
  );
});
