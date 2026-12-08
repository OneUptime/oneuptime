import { beforeAll, describe, expect, test } from "@jest/globals";
import path from "path";
import {
  buildFirstLoad,
  FirstLoadBuild,
  inputsUnder,
} from "../Helpers/FirstLoadBuild";

const COMMON_ROOT: string = path.resolve(__dirname, "..", "..");

/*
 * WHAT EVERY PAGE'S REALTIME CONNECTION LOADS BEFORE THE PAGE DRAWS.
 *
 * Every page of the Dashboard and of the Admin Dashboard opens the realtime
 * connection (UI/Utils/Realtime): a table's live rows, a side menu's live
 * counts. It reads the messages of a postmortem being written together
 * (Types/Realtime/PostmortemDocumentMessages, #12071), and those checked
 * that an update is base64 with isBase64, imported from the collaborative
 * document's Yjs state (Utils/CollaborativeDocument/DocumentYjs) - which
 * brought Yjs, and the Markdown reader and writer the document is read and
 * written with, into every page's first load: on a project's home some 41
 * KiB as a browser is sent it over https, though only the postmortem
 * editor, which loads when it is opened, draws with them.
 * isBase64 is a module of its own (Utils/CollaborativeDocument/
 * DocumentBase64), and the document's state loads with the editor alone.
 *
 * Built as the Dashboard builds (the shared esbuild config, for
 * production), with the connection as the entry and the document's state an
 * import() of its own, as the postmortem editor loads it
 * (Helpers/FirstLoadBuild). packages/Common/Scripts/first-load-budgets.js
 * holds the real pages to the same reading in CI.
 */

interface LeftOut {
  name: string;
  // Part of the path of every module of it, as the metafile names inputs.
  path: string;
}

const LOADED_WITH_THE_EDITOR: ReadonlyArray<LeftOut> = [
  {
    name: "a collaborative document's Yjs state",
    path: "Utils/CollaborativeDocument/DocumentYjs.ts",
  },
  { name: "Yjs", path: "node_modules/yjs/" },
  {
    name: "the Markdown a document is read from",
    path: "Utils/CollaborativeDocument/MarkdownToDocument.ts",
  },
  {
    name: "the Markdown a document is written as",
    path: "Utils/CollaborativeDocument/DocumentToMarkdown.ts",
  },
  {
    name: "marked, which that Markdown is read with",
    path: "node_modules/marked/",
  },
];

let built: FirstLoadBuild | null = null;

beforeAll(() => {
  built = buildFirstLoad({
    entryLines: [
      `export { default as Realtime } from ${JSON.stringify(
        path.join(COMMON_ROOT, "UI/Utils/Realtime"),
      )};`,
      // As the postmortem editor loads it: with the editor, when it is opened.
      `export const loadDocumentState = () => import(${JSON.stringify(
        path.join(COMMON_ROOT, "Utils/CollaborativeDocument/DocumentYjs"),
      )});`,
    ],
    serviceName: "Dashboard",
    publicPath: "/dashboard/dist/",
  });
}, 300000);

describe("what the realtime connection puts in the first load", () => {
  test("is the connection, with the postmortem messages it reads and the check of their base64", () => {
    for (const module of [
      "UI/Utils/Realtime.ts",
      "Types/Realtime/PostmortemDocumentMessages.ts",
      "Utils/CollaborativeDocument/DocumentBase64.ts",
    ]) {
      expect([module, inputsUnder(built!.firstLoad, module).length]).toEqual([
        module,
        1,
      ]);
    }
  });

  test.each(
    LOADED_WITH_THE_EDITOR.map((leftOut: LeftOut): [string, LeftOut] => {
      return [leftOut.name, leftOut];
    }),
  )(
    "leaves out %s, which loads with the postmortem editor",
    (_name: string, leftOut: LeftOut) => {
      expect(inputsUnder(built!.firstLoad, leftOut.path)).toEqual([]);
      expect(
        inputsUnder(built!.loadedLater, leftOut.path).length,
      ).toBeGreaterThan(0);
    },
  );
});
