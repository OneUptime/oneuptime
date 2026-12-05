import fs from "fs";
import path from "path";
import ts from "typescript";

/*
 * A BUNDLE'S SOURCE MAP, AS A BUILD WRITES ONE (#12293).
 *
 * The maps the resolver's tests use are a few hundred bytes: too small for
 * any compressor to say anything of the maps a build uploads (one of 337
 * bytes takes 218 as Brotli). This is one of about 494 KB: twelve of
 * OneUptime's own source files about stack traces, each transpiled by
 * TypeScript with its source inlined (sourcesContent), as one indexed map
 * ("sections") of a bundle of them all - what a bundler writes for a chunk
 * of an app, and what the upload endpoint and the resolver accept.
 */
const BUNDLED_FILES: Array<string> = [
  "Server/Utils/Telemetry/SourceMapResolver.ts",
  "Server/Utils/Telemetry/SourceMapCache.ts",
  "Server/Utils/Telemetry/StackTraceParser.ts",
  "Server/Utils/Telemetry/AppleSymbolication.ts",
  "Server/Utils/Telemetry/ExceptionGrouping.ts",
  "Server/Utils/Telemetry/ExceptionSanitizer.ts",
  "Server/Utils/Telemetry/ExceptionSimilarity.ts",
  "Server/Utils/Telemetry/ExceptionTakeIn.ts",
  "Server/Utils/Telemetry/LogExceptionExtractor.ts",
  "Server/Utils/Telemetry/Telemetry.ts",
  "Types/ObjectID.ts",
  "Types/Date.ts",
];

// packages/Common, from this file's folder.
const COMMON_ROOT: string = path.resolve(__dirname, "../../../../..");

let bundleMap: string | null = null;

// The bundle's map, as JSON. Transpiled once for the run.
export function bundleSourceMap(): string {
  if (bundleMap !== null) {
    return bundleMap;
  }

  const sections: Array<{
    offset: { line: number; column: number };
    map: unknown;
  }> = [];
  let line: number = 0;

  for (const file of BUNDLED_FILES) {
    const output: ts.TranspileOutput = ts.transpileModule(
      fs.readFileSync(path.join(COMMON_ROOT, file), "utf8"),
      {
        fileName: file,
        compilerOptions: {
          sourceMap: true,
          inlineSources: true,
          target: ts.ScriptTarget.ES2019,
          module: ts.ModuleKind.CommonJS,
          experimentalDecorators: true,
        },
      },
    );

    sections.push({
      offset: { line: line, column: 0 },
      map: JSON.parse(output.sourceMapText!),
    });
    line += output.outputText.split("\n").length;
  }

  bundleMap = JSON.stringify({
    version: 3,
    file: "main.4f2a9c.js",
    sections: sections,
  });

  return bundleMap;
}
