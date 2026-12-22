import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import ts from "typescript";
import {
  listSourceFiles,
  toRelativePath,
} from "../../../ForeignHiddenRuleGuard";
import { listBrowserSourceRoots } from "../../LazyLoadedLibraries";

/*
 * react-beautiful-dnd is loaded by the first list that drags its rows, and
 * by no other page (DragAndDropLoader, #5619): about 108 KB of script with
 * the react-redux and redux it runs on, 31 KB gzipped. One module that
 * imports it as a value undoes that for every page that draws the module.
 * The column picker did, which every model table imports: every table page
 * of the Dashboard and the Admin Dashboard downloaded the library before it
 * could draw, though few readers ever open the picker (#12416). The cards
 * view every model table draws (List, ListBody, ListRow) did too, and so did
 * a status page's resource list, a dropdown custom field's options and a
 * monitor's criteria, which a monitor's pages draw.
 *
 * So browser code imports the library's types with `import type`, and the
 * library itself is loaded by DragAndDropLoader's import() alone: a list
 * asks for it with useDragAndDrop, draws its rows as they will look until
 * it is there, and drags them once it is.
 *
 * VALUE_IMPORTS_KEPT lists the modules that still import it as a value.
 * Each is drawn only on the pages its reason names, which load it with
 * their own code. A module taken off the list must be taken off here too,
 * and a new one is not added without the same reason.
 */

const COMMON_ROOT: string = path.resolve(__dirname, "..", "..", "..", "..");
const REPOSITORY_ROOT: string = path.resolve(COMMON_ROOT, "..", "..");

const LIBRARY: string = "react-beautiful-dnd";

// The one module whose import() loads the library.
const LOADER: string =
  "packages/Common/UI/Components/DragAndDrop/DragAndDropLoader.ts";

const VALUE_IMPORTS_KEPT: Record<string, string> = {
  "packages/Common/UI/Components/Workflow/Switch/SwitchEditor.tsx":
    "a workflow's Switch step, drawn by the workflow builder and a workflow run's view",
  "packages/App/FeatureSet/Dashboard/src/Pages/Runbook/View/Steps.tsx":
    "a runbook's steps page",
  "packages/App/FeatureSet/Dashboard/src/Components/FormBuilder/Builder/FormBuilder.tsx":
    "a form's builder page",
  "packages/App/FeatureSet/Dashboard/src/Components/OnCallPolicy/OnCallScheduleLayer/LayerUser.tsx":
    "an on-call schedule's layers page",
};

export type ValueImportKind = "static" | "dynamic" | "require";

export interface ValueImport {
  file: string;
  line: number;
  kind: ValueImportKind;
}

const isLibrary: (specifier: string) => boolean = (
  specifier: string,
): boolean => {
  return specifier === LIBRARY || specifier.startsWith(`${LIBRARY}/`);
};

const namesOnlyTypes: (bindings: ts.NamedImportBindings) => boolean = (
  bindings: ts.NamedImportBindings,
): boolean => {
  return (
    ts.isNamedImports(bindings) &&
    bindings.elements.length > 0 &&
    bindings.elements.every((element: ts.ImportSpecifier): boolean => {
      return element.isTypeOnly;
    })
  );
};

const isValueImportClause: (clause: ts.ImportClause | undefined) => boolean = (
  clause: ts.ImportClause | undefined,
): boolean => {
  // A bare `import "react-beautiful-dnd"` runs the library.
  if (!clause) {
    return true;
  }

  if (clause.isTypeOnly) {
    return false;
  }

  if (clause.name) {
    return true;
  }

  return !clause.namedBindings || !namesOnlyTypes(clause.namedBindings);
};

const isValueExport: (declaration: ts.ExportDeclaration) => boolean = (
  declaration: ts.ExportDeclaration,
): boolean => {
  if (declaration.isTypeOnly) {
    return false;
  }

  const clause: ts.NamedExportBindings | undefined = declaration.exportClause;

  return !(
    clause &&
    ts.isNamedExports(clause) &&
    clause.elements.length > 0 &&
    clause.elements.every((element: ts.ExportSpecifier): boolean => {
      return element.isTypeOnly;
    })
  );
};

const stringArgument: (call: ts.CallExpression) => string | null = (
  call: ts.CallExpression,
): string | null => {
  const argument: ts.Expression | undefined = call.arguments[0];

  return argument &&
    (ts.isStringLiteral(argument) ||
      ts.isNoSubstitutionTemplateLiteral(argument))
    ? argument.text
    : null;
};

// Every place one module's source loads the library: its imports, re-exports, require()s and import()s.
export function findValueImports(
  source: string,
  file: string,
): Array<ValueImport> {
  const sourceFile: ts.SourceFile = ts.createSourceFile(
    file,
    source,
    ts.ScriptTarget.Latest,
    true,
    file.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
  );
  const found: Array<ValueImport> = [];

  const add: (node: ts.Node, kind: ValueImportKind) => void = (
    node: ts.Node,
    kind: ValueImportKind,
  ): void => {
    found.push({
      file: file,
      line:
        sourceFile.getLineAndCharacterOfPosition(node.getStart(sourceFile))
          .line + 1,
      kind: kind,
    });
  };

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (
      ts.isImportDeclaration(node) &&
      ts.isStringLiteral(node.moduleSpecifier) &&
      isLibrary(node.moduleSpecifier.text) &&
      isValueImportClause(node.importClause)
    ) {
      add(node, "static");
    }

    if (
      ts.isExportDeclaration(node) &&
      node.moduleSpecifier &&
      ts.isStringLiteral(node.moduleSpecifier) &&
      isLibrary(node.moduleSpecifier.text) &&
      isValueExport(node)
    ) {
      add(node, "static");
    }

    if (
      ts.isImportEqualsDeclaration(node) &&
      !node.isTypeOnly &&
      ts.isExternalModuleReference(node.moduleReference) &&
      ts.isStringLiteral(node.moduleReference.expression) &&
      isLibrary(node.moduleReference.expression.text)
    ) {
      add(node, "require");
    }

    if (ts.isCallExpression(node)) {
      const specifier: string | null = stringArgument(node);

      if (specifier !== null && isLibrary(specifier)) {
        if (node.expression.kind === ts.SyntaxKind.ImportKeyword) {
          add(node, "dynamic");
        } else if (
          ts.isIdentifier(node.expression) &&
          node.expression.text === "require"
        ) {
          add(node, "require");
        }
      }
    }

    ts.forEachChild(node, visit);
  };

  visit(sourceFile);

  return found;
}

// Every place browser code loads the library, in a stable order.
function scanValueImports(): Array<ValueImport> {
  const found: Array<ValueImport> = [];
  const seen: Set<string> = new Set<string>();

  for (const root of listBrowserSourceRoots(REPOSITORY_ROOT)) {
    for (const file of listSourceFiles(root)) {
      const realFile: string = fs.realpathSync(file);

      if (seen.has(realFile)) {
        continue;
      }

      seen.add(realFile);

      const source: string = fs.readFileSync(file, "utf8");

      if (!source.includes(LIBRARY)) {
        continue;
      }

      found.push(
        ...findValueImports(source, toRelativePath(REPOSITORY_ROOT, file)),
      );
    }
  }

  return found.sort((a: ValueImport, b: ValueImport): number => {
    return a.file.localeCompare(b.file) || a.line - b.line;
  });
}

const kindsIn: (source: string) => Array<ValueImportKind> = (
  source: string,
): Array<ValueImportKind> => {
  return findValueImports(source, "Example.tsx").map(
    (found: ValueImport): ValueImportKind => {
      return found.kind;
    },
  );
};

describe("findValueImports", () => {
  test("finds nothing in an import of the library's types", () => {
    expect(
      kindsIn(
        [
          `import type { DropResult, DroppableProvided } from "${LIBRARY}";`,
          `import { type DraggableProvided } from "${LIBRARY}";`,
          `export type { DropResult } from "${LIBRARY}";`,
          `type Library = typeof import("${LIBRARY}");`,
          `// import { Draggable } from "${LIBRARY}";`,
          `const name: string = "${LIBRARY}";`,
        ].join("\n"),
      ),
    ).toEqual([]);
  });

  test("finds an import that brings the library in with the module", () => {
    expect(
      kindsIn(
        [
          `import { DragDropContext, DropResult } from "${LIBRARY}";`,
          `import { type DropResult, Droppable } from "${LIBRARY}";`,
          `import * as Dnd from "${LIBRARY}";`,
          `import Dnd from "${LIBRARY}";`,
          `import "${LIBRARY}";`,
          `import { Draggable } from "${LIBRARY}/dist/react-beautiful-dnd.esm.js";`,
          `export { Draggable } from "${LIBRARY}";`,
          `export * from "${LIBRARY}";`,
        ].join("\n"),
      ),
    ).toEqual([
      "static",
      "static",
      "static",
      "static",
      "static",
      "static",
      "static",
      "static",
    ]);
  });

  test("finds an import that names only types without saying so", () => {
    // The build drops it, but `import type` is what keeps the next edit from bringing the library back.
    expect(
      kindsIn(`import { DraggableProvidedDragHandleProps } from "${LIBRARY}";`),
    ).toEqual(["static"]);
  });

  test("finds a require() and an import()", () => {
    expect(
      kindsIn(
        [
          `const dnd: unknown = require("${LIBRARY}");`,
          `import dnd2 = require("${LIBRARY}");`,
          `const later: Promise<unknown> = import("${LIBRARY}");`,
        ].join("\n"),
      ),
    ).toEqual(["require", "require", "dynamic"]);
  });

  test("gives the line of each", () => {
    expect(
      findValueImports(
        `import React from "react";\n\nimport { Draggable } from "${LIBRARY}";`,
        "Example.tsx",
      ),
    ).toEqual([{ file: "Example.tsx", line: 3, kind: "static" }]);
  });
});

describe("react-beautiful-dnd in browser code", () => {
  const found: Array<ValueImport> = scanValueImports();

  test("is loaded by DragAndDropLoader's import() alone", () => {
    const loads: Array<ValueImport> = found.filter(
      (valueImport: ValueImport): boolean => {
        return valueImport.file === LOADER;
      },
    );

    expect(loads.length).toBe(1);
    expect(loads[0]!.kind).toBe("dynamic");
  });

  test("is imported as a value by no module but those listed with their reason", () => {
    const unlisted: Array<string> = found
      .filter((valueImport: ValueImport): boolean => {
        return (
          valueImport.file !== LOADER && !VALUE_IMPORTS_KEPT[valueImport.file]
        );
      })
      .map((valueImport: ValueImport): string => {
        return `${valueImport.file}:${valueImport.line} (${valueImport.kind}): import its types with \`import type\`, and the library with useDragAndDrop from ${LOADER}, as Table, List and StaticModelList do`;
      });

    expect(unlisted).toEqual([]);
  });

  test("is still imported as a value by every module listed", () => {
    const importers: Set<string> = new Set<string>(
      found.map((valueImport: ValueImport): string => {
        return valueImport.file;
      }),
    );

    const stale: Array<string> = Object.keys(VALUE_IMPORTS_KEPT)
      .filter((file: string): boolean => {
        return !importers.has(file);
      })
      .map((file: string): string => {
        return `${file} no longer imports ${LIBRARY} as a value: take it off VALUE_IMPORTS_KEPT`;
      });

    expect(stale).toEqual([]);
  });

  test.each([
    "packages/Common/UI/Components/ModelTable/ColumnCustomizationModal.tsx",
    "packages/Common/UI/Components/List/List.tsx",
    "packages/Common/UI/Components/List/ListBody.tsx",
    "packages/Common/UI/Components/List/ListRow.tsx",
    "packages/Common/UI/Components/StatusPage/ResourceList.tsx",
    "packages/Common/UI/Components/CustomFields/DropdownOptionsInput.tsx",
    "packages/App/FeatureSet/Dashboard/src/Components/Form/Monitor/MonitorCriteria.tsx",
    "packages/Common/UI/Components/Table/Table.tsx",
    "packages/Common/UI/Components/Table/TableBody.tsx",
    "packages/Common/UI/Components/Table/TableRow.tsx",
    "packages/Common/UI/Components/ModelList/StaticModelList.tsx",
  ])(
    "%s, which every page with its list draws, imports only its types (#12416)",
    (file: string) => {
      const source: string = fs.readFileSync(
        path.join(REPOSITORY_ROOT, file),
        "utf8",
      );

      expect(source).toContain(LIBRARY);
      expect(findValueImports(source, file)).toEqual([]);
    },
  );
});
