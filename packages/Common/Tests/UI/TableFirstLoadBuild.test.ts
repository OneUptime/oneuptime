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
  test("is the table and what it draws its rows with", () => {
    for (const module of TABLE_MODULES) {
      expect(inputsUnder(built!.firstLoad, `${module}.tsx`).length).toBe(1);
    }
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
});
