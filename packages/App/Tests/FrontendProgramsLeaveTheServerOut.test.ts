import { beforeAll, describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * EACH FRONTEND'S TYPE-CHECK HOLDS ITS OWN FILES, NOT THE SERVER'S (#11572).
 *
 * compile-frontends type-checks each frontend with a tsc of its own, from
 * its own tsconfig.json: every file the folder holds, and every file their
 * imports reach - `import type` ones too. The Admin Dashboard's took in its
 * standalone server, Serve.ts, whose master admin gate
 * (Common/Server/Utils/MasterAdminPageAccess) reads the session and the
 * account through the user-auth middleware and the services: 7,593 of the
 * repository's files, 697 of them services, 2.9 million lines, checked in
 * 82 seconds with an 8 GB heap, against 1,546 files and 22 seconds without
 * it. Serve.ts is the server's, and App's program, which holds the server
 * already, checks it now.
 *
 * So this follows each frontend's imports as tsc builds its program, and
 * fails on one that reaches a service or the user-auth middleware - with
 * the imports that led there - and holds the Admin Dashboard's server to
 * App's program, so the gate is still checked.
 */

const APP_DIRECTORY: string = path.resolve(__dirname, "..");
const FEATURE_SETS: string = path.join(APP_DIRECTORY, "FeatureSet");
const COMMON_DIRECTORY: string = fs.realpathSync(
  path.join(APP_DIRECTORY, "..", "Common"),
);

const FRONTENDS: ReadonlyArray<string> = [
  "Accounts",
  "AdminDashboard",
  "Dashboard",
  "PublicDashboard",
  "StatusPage",
];

// What a frontend's program must not reach: the server's reads of the database.
const SERVER_ONLY: ReadonlyArray<string> = [
  path.join(COMMON_DIRECTORY, "Server", "Services") + path.sep,
  path.join(COMMON_DIRECTORY, "Server", "Middleware", "UserAuthorization.ts"),
];

// Thousands of files are read for the Dashboard alone.
const WALK_TIMEOUT_IN_MS: number = 300000;

interface Program {
  roots: Array<string>;
  // Every file reached, with the file whose import reached it first.
  reachedFrom: Map<string, string | null>;
}

function readProgramRoots(directory: string): {
  roots: Array<string>;
  options: ts.CompilerOptions;
} {
  const configFile: string = path.join(directory, "tsconfig.json");
  const read: { config?: unknown; error?: ts.Diagnostic } = ts.readConfigFile(
    configFile,
    ts.sys.readFile,
  );

  if (read.error) {
    throw new Error(`${configFile}: ${String(read.error.messageText)}`);
  }

  const parsed: ts.ParsedCommandLine = ts.parseJsonConfigFileContent(
    read.config,
    ts.sys,
    directory,
  );

  return {
    roots: parsed.fileNames.map((file: string): string => {
      return fs.realpathSync(file);
    }),
    options: parsed.options,
  };
}

const TYPESCRIPT_FILE: RegExp = /\.tsx?$/;

// A file of the repository's own TypeScript, not an installed package's.
function isRepositoryFile(file: string): boolean {
  return (
    !file.split(path.sep).includes("node_modules") &&
    TYPESCRIPT_FILE.test(file) &&
    !file.endsWith(".d.ts")
  );
}

// The file a specifier names from a file, as the frontend's tsc resolves it.
function resolveImport(
  specifier: string,
  fromFile: string,
  options: ts.CompilerOptions,
  cache: ts.ModuleResolutionCache,
): string | null {
  // "Common/x" is the Common package, however its link is installed.
  const moduleName: string = specifier.startsWith("Common/")
    ? path.join(COMMON_DIRECTORY, specifier.slice("Common/".length))
    : specifier;

  const resolved: ts.ResolvedModuleFull | undefined = ts.resolveModuleName(
    moduleName,
    fromFile,
    options,
    ts.sys,
    cache,
  ).resolvedModule;

  if (!resolved) {
    return null;
  }

  const real: string = fs.realpathSync(resolved.resolvedFileName);

  return isRepositoryFile(real) ? real : null;
}

// A frontend's program, from its tsconfig's files or from these.
function readProgram(directory: string, fromFiles?: Array<string>): Program {
  const configured: { roots: Array<string>; options: ts.CompilerOptions } =
    readProgramRoots(directory);
  const roots: Array<string> = fromFiles || configured.roots;
  const options: ts.CompilerOptions = configured.options;
  const cache: ts.ModuleResolutionCache = ts.createModuleResolutionCache(
    directory,
    (name: string): string => {
      return name;
    },
    options,
  );
  const reachedFrom: Map<string, string | null> = new Map();
  const queue: Array<string> = [];

  for (const root of roots) {
    if (isRepositoryFile(root) && !reachedFrom.has(root)) {
      reachedFrom.set(root, null);
      queue.push(root);
    }
  }

  while (queue.length > 0) {
    const file: string = queue.pop() as string;
    // Imports, `import type` among them, re-exports, import() and require().
    const imports: ts.PreProcessedFileInfo = ts.preProcessFile(
      fs.readFileSync(file, "utf8"),
      true,
      true,
    );

    for (const imported of imports.importedFiles) {
      const target: string | null = resolveImport(
        imported.fileName,
        file,
        options,
        cache,
      );

      if (target && !reachedFrom.has(target)) {
        reachedFrom.set(target, file);
        queue.push(target);
      }
    }
  }

  return { roots, reachedFrom };
}

// The imports from a root that reached a file, as paths from the repository.
function chainTo(program: Program, file: string): Array<string> {
  const chain: Array<string> = [];
  let current: string | null | undefined = file;

  while (current) {
    chain.unshift(path.relative(path.join(APP_DIRECTORY, ".."), current));
    current = program.reachedFrom.get(current);
  }

  return chain;
}

const programs: Map<string, Program> = new Map();

beforeAll(() => {
  for (const frontend of FRONTENDS) {
    programs.set(frontend, readProgram(path.join(FEATURE_SETS, frontend)));
  }
}, WALK_TIMEOUT_IN_MS);

describe("each frontend's type-check holds its own files, not the server's", () => {
  test.each(
    FRONTENDS.map((frontend: string): [string] => {
      return [frontend];
    }),
  )(
    "%s's program reaches no service and not the user-auth middleware",
    (frontend: string) => {
      const program: Program = programs.get(frontend) as Program;

      // It was read: its own files and Common's that its pages use.
      expect(program.reachedFrom.size).toBeGreaterThan(program.roots.length);
      expect(
        [...program.reachedFrom.keys()].some((file: string): boolean => {
          return file.startsWith(path.join(COMMON_DIRECTORY, "UI") + path.sep);
        }),
      ).toBe(true);

      const serverOnly: Array<Array<string>> = [...program.reachedFrom.keys()]
        .filter((file: string): boolean => {
          return SERVER_ONLY.some((prefix: string): boolean => {
            return file === prefix || file.startsWith(prefix);
          });
        })
        .slice(0, 3)
        .map((file: string): Array<string> => {
          return chainTo(program, file);
        });

      expect(serverOnly).toEqual([]);
    },
  );

  test("the Admin Dashboard's server is checked with App's, where the server is", () => {
    const serve: string = fs.realpathSync(
      path.join(FEATURE_SETS, "AdminDashboard", "Serve.ts"),
    );

    expect(
      (programs.get("AdminDashboard") as Program).reachedFrom.has(serve),
    ).toBe(false);
    expect(readProgramRoots(APP_DIRECTORY).roots).toContain(serve);
  });

  test(
    "the guard reaches the server when a frontend's file imports the gate",
    () => {
      // Serve.ts's imports, followed as the Admin Dashboard's program would.
      const serve: string = fs.realpathSync(
        path.join(FEATURE_SETS, "AdminDashboard", "Serve.ts"),
      );
      const reached: Array<string> = [
        ...readProgram(path.join(FEATURE_SETS, "AdminDashboard"), [
          serve,
        ]).reachedFrom.keys(),
      ];

      expect(reached).toContain(SERVER_ONLY[1]);
      expect(
        reached.filter((file: string): boolean => {
          return file.startsWith(SERVER_ONLY[0] as string);
        }).length,
      ).toBeGreaterThan(100);
    },
    WALK_TIMEOUT_IN_MS,
  );
});
