import { beforeAll, describe, expect, test } from "@jest/globals";
import path from "path";
import {
  buildFirstLoad,
  FirstLoadBuild,
  inputsUnder,
} from "../Helpers/FirstLoadBuild";

const COMMON_ROOT: string = path.resolve(__dirname, "..", "..");

/*
 * WHAT A PAGE WITH A TABLE LOADS BEFORE IT DRAWS.
 *
 * Most pages of the Dashboard and of the Admin Dashboard draw a table
 * (ModelTable), so what a table imports statically is in their first load.
 * Import JSON's dialog was: a table that offers Import JSON draws it once
 * the button is pressed, and imported with the table, its code editor and
 * the YAML reader the editor checks with (js-yaml) came with every one -
 * some 82 KB before compression of a project's monitors list. It loads
 * when it is opened now (#12634).
 *
 * So was highlight.js, with the grammars code blocks use: Detail draws a
 * code field with CodeBlock, and a table and a list import Detail (List,
 * ListRow), so its 92 KB before compression came with every one, whether
 * any field held code or not. CodeBlock loads it the first time it shows
 * code now, and shows the code plain until then (#12635).
 *
 * And so was what reads a rule's conditions: a list of rules says them in
 * a column (Match Criteria) and in its help, and any other list has
 * neither. The engine that reads and matches them came with every one,
 * 12 KB as a browser is sent it. A list of rules asks for it as it draws
 * now, beside its rows (#22229, LazyRuleCriteriaTable).
 *
 * Built as the Dashboard builds (the shared esbuild config, for
 * production), with a table and what it draws its rows with as the entry
 * (Helpers/FirstLoadBuild). packages/Common/Scripts/first-load-budgets.js
 * holds the real pages to the same reading in CI.
 */
const TABLE_MODULES: ReadonlyArray<string> = [
  "UI/Components/ModelTable/ModelTable",
  "UI/Components/List/List",
  "UI/Components/Detail/Detail",
];

interface LeftOut {
  name: string;
  path: string;
}

const LOADED_WHEN_OPENED: ReadonlyArray<LeftOut> = [
  {
    name: "Import JSON's dialog",
    path: "UI/Components/ImportExport/ImportModelsModal.tsx",
  },
  {
    name: "the code editor the dialog takes the JSON in",
    path: "UI/Components/CodeEditor/CodeEditor.tsx",
  },
  {
    name: "the YAML check the editor runs",
    path: "Types/Code/YamlSyntax.ts",
  },
  {
    name: "the YAML reader the check runs on",
    path: "node_modules/js-yaml/",
  },
];

const LOADED_WHEN_CODE_IS_SHOWN: ReadonlyArray<LeftOut> = [
  {
    name: "the grammars a code block highlights with",
    path: "UI/Components/CodeBlock/LanguageRegistry.ts",
  },
  {
    name: "highlight.js's core and grammars",
    path: "node_modules/highlight.js/lib/",
  },
];

const LOADED_WITH_A_LIST_OF_RULES: ReadonlyArray<LeftOut> = [
  {
    name: "a rule's conditions in a sentence",
    path: "UI/Components/RuleCriteria/RuleCriteriaSummary.tsx",
  },
  {
    name: "the help on what a condition can say",
    path: "UI/Components/RuleCriteria/RuleCriteriaTableHelp.ts",
  },
  {
    name: "the fields a condition compares",
    path: "UI/Components/RuleCriteria/RuleCriteriaFields.ts",
  },
  {
    name: "the names of the records each kind of rule is for",
    path: "UI/Components/RuleCriteria/RuleCriteriaSubjectCopy.ts",
  },
  {
    name: "the fields every kind of rule can compare",
    path: "Types/Rules/RuleCriteriaFieldRegistry.ts",
  },
  {
    name: "the engine that matches a record to a rule",
    path: "Utils/Rules/RuleCriteriaMatcher.ts",
  },
];

let built: FirstLoadBuild | null = null;

beforeAll(() => {
  built = buildFirstLoad({
    entryLines: TABLE_MODULES.map((module: string, index: number): string => {
      return `export { default as Module${index} } from ${JSON.stringify(
        path.join(COMMON_ROOT, module),
      )};`;
    }),
    serviceName: "Dashboard",
    publicPath: "/dashboard/dist/",
  });
}, 300000);

describe("what a table puts in the first load", () => {
  test("is the table and what it draws its rows with, its code block among them", () => {
    for (const module of TABLE_MODULES) {
      expect(inputsUnder(built!.firstLoad, `${module}.tsx`).length).toBe(1);
    }

    expect(
      inputsUnder(built!.firstLoad, "UI/Components/CodeBlock/CodeBlock.tsx")
        .length,
    ).toBe(1);
    // Its theme, so a code block's box is drawn dark from its first frame, its code plain.
    expect(
      inputsUnder(
        built!.firstLoad,
        "node_modules/highlight.js/styles/a11y-dark.css",
      ).length,
    ).toBe(1);
  });

  test.each(
    LOADED_WHEN_OPENED.map((leftOut: LeftOut): [string, LeftOut] => {
      return [leftOut.name, leftOut];
    }),
  )(
    "leaves out %s, which loads in a file of its own when Import JSON is opened",
    (_name: string, leftOut: LeftOut) => {
      expect(inputsUnder(built!.firstLoad, leftOut.path)).toEqual([]);
      expect(
        inputsUnder(built!.loadedLater, leftOut.path).length,
      ).toBeGreaterThan(0);
    },
  );

  test.each(
    LOADED_WHEN_CODE_IS_SHOWN.map((leftOut: LeftOut): [string, LeftOut] => {
      return [leftOut.name, leftOut];
    }),
  )(
    "leaves out %s, which loads in a file of its own when a code block first shows code",
    (_name: string, leftOut: LeftOut) => {
      expect(inputsUnder(built!.firstLoad, leftOut.path)).toEqual([]);
      expect(
        inputsUnder(built!.loadedLater, leftOut.path).length,
      ).toBeGreaterThan(0);
    },
  );

  // Whether a list is one of rules is asked by every list, and stays.
  test("keeps the question whether a list is one of rules, and the column such a list has", () => {
    for (const module of [
      "UI/Components/RuleCriteria/RuleCriteriaLegacyFields.ts",
      "UI/Components/RuleCriteria/RuleCriteriaModelTable.tsx",
      "UI/Components/RuleCriteria/LazyRuleCriteriaTable.tsx",
    ]) {
      expect(inputsUnder(built!.firstLoad, module)).toHaveLength(1);
    }
  });

  test.each(
    LOADED_WITH_A_LIST_OF_RULES.map((leftOut: LeftOut): [string, LeftOut] => {
      return [leftOut.name, leftOut];
    }),
  )(
    "leaves out %s, which loads in a file of its own when a list of rules is drawn (#22229)",
    (_name: string, leftOut: LeftOut) => {
      expect(inputsUnder(built!.firstLoad, leftOut.path)).toEqual([]);
      expect(
        inputsUnder(built!.loadedLater, leftOut.path).length,
      ).toBeGreaterThan(0);
    },
  );
});
