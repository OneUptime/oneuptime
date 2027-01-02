import path from "path";
import ts from "typescript";
import {
  LOCATOR_CHAIN_METHODS,
  MethodTable,
  PLAYWRIGHT_METHODS,
  WITHHELD_OPTIONS,
} from "../../src/SyntheticRuntime/PlaywrightMethodArguments";

/*
 * The table of what a script may pass to Playwright, against the type
 * definitions of the Playwright version installed.
 *
 * An upgrade of Playwright that fails here has added, renamed or removed
 * something, and the failure names it. Before listing a new option in
 * PlaywrightMethodArguments, read what it does: one that reaches the
 * runner's files, programs or functions belongs in WITHHELD_OPTIONS.
 */

interface TypedMethod {
  // How many arguments come before the options.
  positional: number;
  options: Array<string>;
}

// The interface behind each kind of object in the table.
const INTERFACES: Record<keyof typeof PLAYWRIGHT_METHODS, string> = {
  "browser-context": "BrowserContext",
  dialog: "Dialog",
  disposable: "Disposable",
  "element-handle": "ElementHandle",
  "file-chooser": "FileChooser",
  frame: "Frame",
  "js-handle": "JSHandle",
  keyboard: "Keyboard",
  locator: "Locator",
  mouse: "Mouse",
  page: "Page",
  request: "Request",
  response: "Response",
  touchscreen: "Touchscreen",
};
const CHAIN_INTERFACES: Record<keyof typeof LOCATOR_CHAIN_METHODS, string> = {
  frame: "Frame",
  "frame-locator": "FrameLocator",
  locator: "Locator",
  page: "Page",
};

const OPTIONS_PARAMETER_PATTERN: RegExp = /^options/;

/*
 * Options Playwright acts on although its types leave them out. A script is
 * plain JavaScript and may use them, so they are kept.
 */
function isKeptThoughUntyped(
  kind: string,
  method: string,
  option: string,
): boolean {
  return (
    (kind === "locator" && option === "strict") ||
    (["page", "frame"].includes(kind) &&
      ["click", "dblclick"].includes(method) &&
      option === "steps") ||
    (kind === "locator" && method === "elementHandle" && option === "state") ||
    (method === "locator" && option === "visible")
  );
}

// Reads a method's arguments from Playwright's types, all overloads together.
function createTypeReader(): (
  interfaceName: string,
  method: string,
) => TypedMethod | undefined {
  const typesFile: string = path.join(
    path.dirname(require.resolve("playwright-core/package.json")),
    "types",
    "types.d.ts",
  );
  const program: ts.Program = ts.createProgram([typesFile], {
    lib: ["lib.es2022.d.ts", "lib.dom.d.ts"],
    noEmit: true,
    skipLibCheck: true,
    strict: true,
    types: [],
  });
  const checker: ts.TypeChecker = program.getTypeChecker();
  const source: ts.SourceFile = program.getSourceFile(
    typesFile,
  ) as ts.SourceFile;
  const exported: Map<string, ts.Symbol> = new Map(
    checker
      .getExportsOfModule(checker.getSymbolAtLocation(source) as ts.Symbol)
      .map((symbol: ts.Symbol): [string, ts.Symbol] => {
        return [symbol.name, symbol];
      }),
  );

  return (interfaceName: string, method: string): TypedMethod | undefined => {
    const property: ts.Symbol | undefined = checker.getPropertyOfType(
      checker.getDeclaredTypeOfSymbol(exported.get(interfaceName) as ts.Symbol),
      method,
    );
    if (!property) {
      return undefined;
    }

    const options: Set<string> = new Set();
    let positional: number = 0;

    for (const signature of checker
      .getTypeOfSymbolAtLocation(property, source)
      .getCallSignatures()) {
      const parameters: ReadonlyArray<ts.Symbol> = signature.getParameters();
      const last: ts.Symbol | undefined = parameters[parameters.length - 1];

      if (!last || !OPTIONS_PARAMETER_PATTERN.test(last.name)) {
        positional = Math.max(positional, parameters.length);
        continue;
      }

      positional = Math.max(positional, parameters.length - 1);
      const type: ts.Type = checker.getTypeOfSymbolAtLocation(last, source);
      for (const part of type.isUnion() ? type.types : [type]) {
        // waitForEvent takes a predicate in place of its options.
        if (part.getCallSignatures().length === 0) {
          for (const option of checker.getPropertiesOfType(part)) {
            options.add(option.name);
          }
        }
      }
    }

    return { positional, options: [...options] };
  };
}

describe("PlaywrightMethodArguments", () => {
  const methods: Array<{
    callee: string;
    kind: string;
    method: string;
    positional: number;
    options: ReadonlyArray<string>;
    typed: TypedMethod | undefined;
  }> = [];

  beforeAll(() => {
    const readType: ReturnType<typeof createTypeReader> = createTypeReader();

    const add: (
      tables: Readonly<Record<string, MethodTable>>,
      interfaces: Readonly<Record<string, string>>,
    ) => void = (
      tables: Readonly<Record<string, MethodTable>>,
      interfaces: Readonly<Record<string, string>>,
    ): void => {
      for (const [kind, table] of Object.entries(tables)) {
        for (const [method, accepted] of Object.entries(table)) {
          methods.push({
            callee: `${kind}.${method}`,
            kind,
            method,
            positional: accepted.positional.length,
            options: accepted.options,
            typed: readType(interfaces[kind] as string, method),
          });
        }
      }
    };

    add(PLAYWRIGHT_METHODS, INTERFACES);
    add(LOCATOR_CHAIN_METHODS, CHAIN_INTERFACES);
  });

  // Every "callee: option" that `select` picks, over the whole table.
  function collect(
    select: (data: {
      kind: string;
      method: string;
      listed: ReadonlyArray<string>;
      typed: ReadonlyArray<string>;
    }) => ReadonlyArray<string>,
  ): Array<string> {
    return methods.flatMap((entry: (typeof methods)[number]) => {
      return select({
        kind: entry.kind,
        method: entry.method,
        listed: entry.options,
        typed: entry.typed?.options || [],
      }).map((option: string): string => {
        return `${entry.callee}: ${option}`;
      });
    });
  }

  test("lists only methods Playwright has, with as many arguments before the options", () => {
    expect(methods.length).toBeGreaterThan(200);
    expect(
      methods
        .filter((entry: (typeof methods)[number]): boolean => {
          return entry.typed?.positional !== entry.positional;
        })
        .map((entry: (typeof methods)[number]): string => {
          return `${entry.callee}: ${entry.positional} listed, ${entry.typed?.positional} in Playwright's types`;
        }),
    ).toEqual([]);
  });

  test("lists or withholds every option in Playwright's types", () => {
    expect(
      collect((data: Parameters<Parameters<typeof collect>[0]>[0]) => {
        return data.typed.filter((option: string): boolean => {
          return !data.listed.includes(option) && !WITHHELD_OPTIONS.has(option);
        });
      }),
    ).toEqual([]);
  });

  test("lists no option that Playwright does not have", () => {
    expect(
      collect((data: Parameters<Parameters<typeof collect>[0]>[0]) => {
        return data.listed.filter((option: string): boolean => {
          return (
            !data.typed.includes(option) &&
            !isKeptThoughUntyped(data.kind, data.method, option)
          );
        });
      }),
    ).toEqual([]);
  });

  test("withholds only options that Playwright has", () => {
    const typed: Set<string> = new Set(
      methods.flatMap((entry: (typeof methods)[number]): Array<string> => {
        return entry.typed?.options || [];
      }),
    );
    expect(
      [...WITHHELD_OPTIONS.keys()].filter((option: string): boolean => {
        return !typed.has(option);
      }),
    ).toEqual([]);
  });
});
