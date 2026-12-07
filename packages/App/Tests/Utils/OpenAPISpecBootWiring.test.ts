import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import os from "os";
import path from "path";
import ts from "typescript";

/*
 * The OpenAPI spec the App serves at GET /api/openapi/spec.
 *
 * Building it walks every model for seven to ten seconds of CPU, and the
 * document is 33 MB of objects. So the App image builds the whole spec
 * when the image is built, and the App reads it a few seconds after the pod
 * is ready (OpenAPISpecPrebuilt, #12497). From the sources, the App builds
 * it in a thread of its own (OpenAPISpecThread, #12168), as it builds a
 * ?group= spec. Either way it keeps only the gzipped JSON
 * (OpenAPIUtil.getOpenAPISpecResponse, about 1 MB): on the event loop, the
 * build held every request of the pod.
 * generateOpenAPISpec and buildOpenAPISpecResponse build it where they are
 * called, and generateOpenAPISpec keeps the document, for scripts and
 * tests: a server that called either would hold its event loop for the
 * build, and with generateOpenAPISpec the 33 MB for as long as it runs.
 *
 * Read from the source with comments removed, so prose cannot satisfy it.
 */

const APP_ROOT: string = path.join(__dirname, "..", "..");
const PACKAGES: string = path.join(APP_ROOT, "..");
const REPO_ROOT: string = path.join(PACKAGES, "..");
const INDEX_PATH: string = path.join(APP_ROOT, "Index.ts");
const OPENAPI_UTIL: string = path.join(
  PACKAGES,
  "Common",
  "Server",
  "Utils",
  "OpenAPI.ts",
);
const KEEPS_THE_DOCUMENT: string = "generateOpenAPISpec(";

function code(filePath: string): string {
  const source: string = fs.readFileSync(filePath, "utf8");
  const sourceFile: ts.SourceFile = ts.createSourceFile(
    path.basename(filePath),
    source,
    ts.ScriptTarget.Latest,
    true,
    filePath.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
  );
  return ts.createPrinter({ removeComments: true }).printFile(sourceFile);
}

function indexOfOnly(haystack: string, needle: string): number {
  const first: number = haystack.indexOf(needle);
  expect({ needle, found: first >= 0 }).toEqual({ needle, found: true });
  expect({
    needle,
    unique: haystack.indexOf(needle, first + 1) === -1,
  }).toEqual({ needle, unique: true });
  return first;
}

// Directories that hold no server code, or none of this repository's own.
const SKIPPED_DIRECTORIES: ReadonlySet<string> = new Set<string>([
  "node_modules",
  "build",
  "dist",
  "Tests",
]);

function serverFiles(directory: string): Array<string> {
  const files: Array<string> = [];
  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    if (entry.name.startsWith(".")) {
      continue;
    }
    const full: string = path.join(directory, entry.name);
    if (entry.isDirectory()) {
      if (!SKIPPED_DIRECTORIES.has(entry.name)) {
        files.push(...serverFiles(full));
      }
    } else if (
      (entry.name.endsWith(".ts") || entry.name.endsWith(".tsx")) &&
      !entry.name.endsWith(".d.ts")
    ) {
      files.push(full);
    }
  }
  return files;
}

describe("App/Index.ts pre-warms the OpenAPI spec asynchronously after boot", () => {
  const source: string = code(INDEX_PATH);

  test("as the gzipped response the route serves, scheduled asynchronously after the startup gate opens", () => {
    const built: number = indexOfOnly(
      source,
      "OpenAPIUtil.getOpenAPISpecResponse()",
    );
    const open: number = indexOfOnly(source, "StartupGate.open();");

    // Pod readiness must never wait on OpenAPI spec generation.
    expect(open).toBeLessThan(built);

    // The pre-warm runs asynchronously in a timer (or immediate) after boot.
    const afterOpen: string = source.slice(open, built);
    expect(afterOpen).toMatch(/\b(setTimeout|setImmediate)\s*\(/);
  });

  test("and a build that failed is logged, never left as an unhandled rejection", () => {
    expect(source).toContain("OpenAPIUtil.getOpenAPISpecResponse().catch(");
  });

  test("and never as the document generateOpenAPISpec keeps", () => {
    expect(source).not.toContain(KEEPS_THE_DOCUMENT);
  });
});

/*
 * A method of OpenAPIUtil, as its source has it with comments removed: the
 * code its callers run.
 */
function methodOf(filePath: string, name: string): string {
  const sourceFile: ts.SourceFile = ts.createSourceFile(
    path.basename(filePath),
    fs.readFileSync(filePath, "utf8"),
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.TS,
  );
  const printer: ts.Printer = ts.createPrinter({ removeComments: true });
  let found: string | null = null;

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      ts.isMethodDeclaration(node) &&
      ts.isIdentifier(node.name) &&
      node.name.text === name
    ) {
      found = printer.printNode(ts.EmitHint.Unspecified, node, sourceFile);
    }
    ts.forEachChild(node, visit);
  };
  visit(sourceFile);

  expect({ name, found: found !== null }).toEqual({ name, found: true });
  return found || "";
}

/*
 * The whole spec is read from the file the image built (OpenAPISpecPrebuilt,
 * #12497) or, where there is none, built in the thread, as a ?group= spec
 * always is.
 */
describe("the spec the route serves is read from the image or built in its thread, never on the event loop", () => {
  test.each([
    ["getOpenAPISpecResponse", /\bOpenAPIUtil\.readOrBuildWholeSpec\(/],
    [
      "getScopedOpenAPISpecResponse",
      /\b(OpenAPIUtil\.buildInThread|OpenAPIUtil\.getOpenAPISpecResponse)\(/,
    ],
    [
      "readOrBuildWholeSpec",
      /\bOpenAPIUtil\.readPrebuiltSpec\([\s\S]*\bOpenAPIUtil\.buildInThread\(|\bOpenAPIUtil\.buildInThread\([\s\S]*\bOpenAPIUtil\.readPrebuiltSpec\(/,
    ],
    [
      "readPrebuiltSpec",
      /\breadPrebuiltOpenAPISpec\([\s\S]*\bOpenAPIUtil\.buildInThread\(/,
    ],
  ])(
    "OpenAPIUtil.%s reads the image's spec or builds in the thread",
    (name: string, reaches: RegExp) => {
      const method: string = methodOf(OPENAPI_UTIL, name);

      expect(method).toMatch(reaches);
      for (const builder of [
        "buildOpenAPISpec(",
        "buildOpenAPISpecResponse(",
        "toGzippedSpecResponse(",
        "generateOpenAPISpec(",
      ]) {
        expect({ name, builder, calls: method.includes(builder) }).toEqual({
          name,
          builder,
          calls: false,
        });
      }
    },
  );

  test("its thread is what builds the spec where it is", () => {
    const thread: string = code(
      path.join(PACKAGES, "Common", "Server", "Utils", "OpenAPISpecThread.ts"),
    );
    const worker: string = fs.readFileSync(
      path.join(PACKAGES, "Common", "Server", "Utils", "OpenAPISpecWorker.cjs"),
      "utf8",
    );

    expect(thread).toContain('"OpenAPISpecWorker.cjs"');
    expect(worker).toContain("OpenAPIUtil.buildOpenAPISpecResponse(groups)");
  });
});

// Whether a file's code (comments aside) calls generateOpenAPISpec.
function keepsTheDocument(file: string): boolean {
  return callsAny(file, [KEEPS_THE_DOCUMENT]);
}

// Whether a file's code (comments aside) calls any of these.
function callsAny(file: string, calls: ReadonlyArray<string>): boolean {
  const source: string = fs.readFileSync(file, "utf8");

  if (
    !calls.some((call: string): boolean => {
      return source.includes(call);
    })
  ) {
    return false;
  }

  const printed: string = code(file);

  return calls.some((call: string): boolean => {
    return printed.includes(call);
  });
}

// The App and Common's server code: what serves the spec and all it runs.
function filesOfTheServer(): Array<string> {
  return [APP_ROOT, path.join(PACKAGES, "Common", "Server")].flatMap(
    (root: string): Array<string> => {
      return serverFiles(root);
    },
  );
}

describe("no server code keeps the OpenAPI document", () => {
  test("only scripts and tests call generateOpenAPISpec", () => {
    const callers: Array<string> = [];
    let read: number = 0;
    for (const file of filesOfTheServer()) {
      read++;
      // Where it is defined, beside getOpenAPISpecResponse.
      if (file !== OPENAPI_UTIL && keepsTheDocument(file)) {
        callers.push(path.relative(REPO_ROOT, file));
      }
    }

    expect(read).toBeGreaterThan(1000);
    expect(callers).toEqual([]);
  });

  /*
   * Only two places build it: the spec's thread (OpenAPISpecWorker.cjs), and
   * the script the image build runs once to build the whole spec (#12497).
   * No running server runs that script.
   */
  test("and none builds the spec where it runs: only the spec's thread does (OpenAPISpecWorker.cjs), and the image's build", () => {
    const callers: Array<string> = [];
    let read: number = 0;
    for (const file of filesOfTheServer()) {
      read++;
      if (
        file !== OPENAPI_UTIL &&
        callsAny(file, [
          ".buildOpenAPISpec(",
          ".buildOpenAPISpecResponse(",
          ".buildPrebuiltOpenAPISpec(",
        ])
      ) {
        callers.push(path.relative(REPO_ROOT, file));
      }
    }

    expect(read).toBeGreaterThan(1000);
    expect(callers).toEqual([
      path.join(
        "packages",
        "Common",
        "Server",
        "Utils",
        "OpenAPISpecPrebuild.ts",
      ),
    ]);
  });

  test("the scan sees a call, and not a comment that names it", () => {
    const directory: string = fs.mkdtempSync(
      path.join(os.tmpdir(), "openapi-spec-boot-wiring-"),
    );
    try {
      const calls: string = path.join(directory, "Calls.ts");
      const names: string = path.join(directory, "Names.ts");
      fs.writeFileSync(
        calls,
        'import OpenAPIUtil from "Common/Server/Utils/OpenAPI";\nOpenAPIUtil.generateOpenAPISpec();\n',
      );
      fs.writeFileSync(
        names,
        "// Not OpenAPIUtil.generateOpenAPISpec(): it keeps the document.\nexport const kept: boolean = false;\n",
      );

      expect(keepsTheDocument(calls)).toBe(true);
      expect(keepsTheDocument(names)).toBe(false);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });
});
