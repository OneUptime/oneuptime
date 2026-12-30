import { beforeAll, describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * The generated types compiled as a program written against the package
 * compiles them: Fixtures/TypedUsage.ts uses every part of the SDK through
 * src/index.ts (so every generated model and descriptor is compiled with
 * it), and Fixtures/Uncompiled/MismatchedDescriptors.ts holds descriptors
 * that disagree with their interfaces, which must not compile.
 */

const PACKAGE_DIRECTORY: string = path.resolve(__dirname, "..");
const FIXTURES_DIRECTORY: string = path.join(__dirname, "Fixtures");
const USAGE_FIXTURE: string = path.join(FIXTURES_DIRECTORY, "TypedUsage.ts");
const MISMATCHED_FIXTURE: string = path.join(
  FIXTURES_DIRECTORY,
  "Uncompiled",
  "MismatchedDescriptors.ts",
);
const RUNTIME_DIRECTORY: string = path.join(
  PACKAGE_DIRECTORY,
  "src",
  "runtime",
);
const INTERNAL_ENTRY: string = path.join(
  PACKAGE_DIRECTORY,
  "src",
  "internal.ts",
);
const GENERATED_DIRECTORY: string = path.join(
  PACKAGE_DIRECTORY,
  "src",
  "generated",
);
const TS_SDK_GENERATOR: string = path.resolve(
  PACKAGE_DIRECTORY,
  "..",
  "..",
  "rust",
  "crates",
  "ou-codegen",
  "src",
  "ts_sdk.rs",
);

const RUNTIME_EXPORTS_LIST: RegExp =
  /pub const RUNTIME_EXPORTS: &\[&str\] = &\[([^\]]*)\];/;
const QUOTED: RegExp = /"([^"]+)"/g;
const ERROR_MARK: string = "// error:";

interface Problem {
  readonly file: string;
  readonly line: number;
  readonly code: number;
  readonly message: string;
}

// The options the tests compile with: the package's own, strict as they are.
function compilerOptions(): ts.CompilerOptions {
  const configPath: string = path.join(__dirname, "tsconfig.json");
  const config: { config?: unknown } = ts.readConfigFile(
    configPath,
    ts.sys.readFile,
  );

  return {
    ...ts.parseJsonConfigFileContent(
      config.config,
      ts.sys,
      path.dirname(configPath),
    ).options,
    noEmit: true,
  };
}

function problemsOf(program: ts.Program): Array<Problem> {
  return ts
    .getPreEmitDiagnostics(program)
    .map((diagnostic: ts.Diagnostic): Problem => {
      const file: ts.SourceFile | undefined = diagnostic.file;

      return {
        file: file ? path.relative(PACKAGE_DIRECTORY, file.fileName) : "",
        line: file
          ? file.getLineAndCharacterOfPosition(diagnostic.start || 0).line + 1
          : 0,
        code: diagnostic.code,
        message: ts.flattenDiagnosticMessageText(diagnostic.messageText, " "),
      };
    });
}

function exportsOf(program: ts.Program, fileName: string): Array<string> {
  const checker: ts.TypeChecker = program.getTypeChecker();
  const source: ts.SourceFile | undefined = program.getSourceFile(fileName);
  const symbol: ts.Symbol | undefined = source
    ? checker.getSymbolAtLocation(source)
    : undefined;

  if (!symbol) {
    throw new Error(`${fileName} is not a module of the program.`);
  }

  return checker.getExportsOfModule(symbol).map((exported: ts.Symbol) => {
    return exported.getName();
  });
}

function sourceFilesUnder(
  program: ts.Program,
  directory: string,
): Array<string> {
  return program
    .getSourceFiles()
    .map((source: ts.SourceFile): string => {
      return path.resolve(source.fileName);
    })
    .filter((fileName: string): boolean => {
      return fileName.startsWith(directory + path.sep);
    });
}

describe("the generated types", () => {
  let usage: ts.Program;

  beforeAll(() => {
    usage = ts.createProgram([USAGE_FIXTURE], compilerOptions());
  });

  test("compile with a program that uses them, which each line marked @ts-expect-error fails", () => {
    // An @ts-expect-error whose line compiles is itself an error (TS2578), so none means each failed.
    expect(problemsOf(usage)).toEqual([]);

    const directives: Array<string> = fs
      .readFileSync(USAGE_FIXTURE, "utf8")
      .split("\n")
      .filter((line: string): boolean => {
        return line.trim().startsWith("// @ts-expect-error");
      });

    expect(directives).toHaveLength(18);
  });

  test("are every model's: the program compiled each generated file", () => {
    const generated: Array<string> = sourceFilesUnder(
      usage,
      GENERATED_DIRECTORY,
    );
    const onDisk: Array<string> = ["DatabaseModels", "AnalyticsModels"]
      .flatMap((folder: string): Array<string> => {
        return fs
          .readdirSync(path.join(GENERATED_DIRECTORY, folder))
          .map((name: string): string => {
            return path.join(GENERATED_DIRECTORY, folder, name);
          });
      })
      .concat([path.join(GENERATED_DIRECTORY, "Index.ts")]);

    expect(generated.sort()).toEqual(onDisk.sort());
    expect(generated.length).toBeGreaterThan(600);
    // Public root never pulls in InternalModels/.
    expect(
      generated.filter((fileName: string): boolean => {
        return fileName.includes(`${path.sep}InternalModels${path.sep}`);
      }),
    ).toEqual([]);
  });

  test("the @oneuptime/sdk/internal entry compiles every generated internal model against its descriptor", () => {
    const internalProgram: ts.Program = ts.createProgram(
      [INTERNAL_ENTRY],
      compilerOptions(),
    );
    expect(problemsOf(internalProgram)).toEqual([]);

    const internalDir: string = path.join(
      GENERATED_DIRECTORY,
      "InternalModels",
    );
    const compiledInternal: Array<string> = sourceFilesUnder(
      internalProgram,
      internalDir,
    );
    const onDiskInternal: Array<string> = fs
      .readdirSync(internalDir)
      .map((name: string): string => {
        return path.join(internalDir, name);
      });

    expect(compiledInternal.sort()).toEqual(onDiskInternal.sort());
    expect(onDiskInternal).toHaveLength(9); // 8 UI-used internal models + Index.ts
  });

  test("a descriptor that says otherwise than its model's interface does not compile", () => {
    const problems: Array<Problem> = problemsOf(
      ts.createProgram([MISMATCHED_FIXTURE], compilerOptions()),
    );
    const marked: Array<number> = fs
      .readFileSync(MISMATCHED_FIXTURE, "utf8")
      .split("\n")
      .flatMap((line: string, index: number): Array<number> => {
        return line.includes(ERROR_MARK) ? [index + 1] : [];
      });

    expect(marked).toHaveLength(16);
    expect(
      problems.map((problem: Problem): string => {
        return problem.file;
      }),
    ).toEqual(
      marked.map((): string => {
        return path.relative(PACKAGE_DIRECTORY, MISMATCHED_FIXTURE);
      }),
    );
    expect(
      problems.map((problem: Problem): number => {
        return problem.line;
      }),
    ).toEqual(marked);
  });

  test("no model takes a name of the runtime's, which the generator knows them all by", () => {
    const runtimeExports: Array<string> = fs
      .readdirSync(RUNTIME_DIRECTORY)
      .flatMap((name: string): Array<string> => {
        return exportsOf(usage, path.join(RUNTIME_DIRECTORY, name));
      });
    const indexExports: Array<string> = [
      "DATABASE_MODEL_DESCRIPTORS",
      "ANALYTICS_MODEL_DESCRIPTORS",
    ];

    const generator: string = fs.readFileSync(TS_SDK_GENERATOR, "utf8");
    const list: string | undefined = RUNTIME_EXPORTS_LIST.exec(generator)?.[1];
    const known: Array<string> = Array.from(
      (list || "").matchAll(QUOTED),
      (match: RegExpMatchArray): string => {
        return match[1] || "";
      },
    );

    expect(known).toContain("OneUptimeClient");
    expect([...known].sort()).toEqual(
      [...runtimeExports, ...indexExports].sort(),
    );

    const taken: Set<string> = new Set<string>(known);
    const modelExports: Array<string> = sourceFilesUnder(
      usage,
      GENERATED_DIRECTORY,
    )
      .filter((fileName: string): boolean => {
        return !fileName.endsWith(`${path.sep}Index.ts`);
      })
      .flatMap((fileName: string): Array<string> => {
        return exportsOf(usage, fileName);
      });

    // A Postgres model's interface, descriptor, columns and relations; a ClickHouse model's first three.
    expect(modelExports.length).toBe(
      fs.readdirSync(path.join(GENERATED_DIRECTORY, "DatabaseModels")).length *
        4 +
        fs.readdirSync(path.join(GENERATED_DIRECTORY, "AnalyticsModels"))
          .length *
          3,
    );
    expect(
      modelExports.filter((name: string): boolean => {
        return taken.has(name);
      }),
    ).toEqual([]);
  });
});
