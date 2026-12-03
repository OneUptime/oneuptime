import { beforeAll, describe, expect, test } from "@jest/globals";
import path from "path";
import {
  buildFirstLoad,
  FirstLoadBuild,
  inputsUnder,
} from "../Helpers/FirstLoadBuild";

const COMMON_ROOT: string = path.resolve(__dirname, "..", "..");
const FEATURE_SETS: string = path.resolve(
  COMMON_ROOT,
  "..",
  "App",
  "FeatureSet",
);
const COMPONENTS: string = "Dashboard/src/Components";

/*
 * WHAT EVERY DASHBOARD PAGE LOADS FOR THE COMMAND PALETTE AND ASK AI (#12412).
 *
 * The Dashboard mounts both at its root (App.tsx), on every page, and both
 * draw nothing until they are opened. Imported statically, they were in the
 * first load of every page: on a project's home, 244 KB of Ask AI and
 * 191 KB of the palette before compression, 142 KB of it the index of
 * every page and of every record's pages the palette searches - and what
 * only they imported, 2.8 MB before compression in all. Most of that was
 * every kind of monitor's alert templates and metric catalogs, which Ask
 * AI's tool cards read through their guided-setup links
 * (MonitorRecommendationCatalog). As a browser is sent it, a project's home
 * went from 2,186,850 bytes to 1,609,787
 * (packages/Common/Scripts/first-load-budgets.js measures the page). App.tsx
 * mounts what stands in for each now (LazyDashboardCommandPalette,
 * LazyAskAiPanel): a file of its own, fetched once the page has settled, or
 * at once by a way in used before then.
 *
 * The palette's helpers stay in every page's first load: the keyboard
 * shortcuts and Quick Create, which every page draws, import them. They read
 * what an entry of the page index is from PageSearchTypes, not from the
 * index, which would bring the whole index back with them.
 *
 * Built as the Dashboard builds (the shared esbuild config, for
 * production), with the two stand-ins and the helpers as the entry
 * (Helpers/FirstLoadBuild). Their sources read "Common/..." and their
 * packages through Common, which is all the Common Test workflow installs -
 * but for the packages below.
 */

/*
 * What the panel builds that the Dashboard installs and Common does not: a
 * conversation's PDF import()s jspdf and jspdf-autotable as one is made
 * (AskAiChartFirstLoadBuild.test.ts).
 */
const DASHBOARD_ONLY_PACKAGES: ReadonlyArray<string> = [
  "jspdf",
  "jspdf-autotable",
];

let built: FirstLoadBuild | null = null;

beforeAll(() => {
  built = buildFirstLoad({
    entryLines: [
      `export { default as LazyAskAiPanel } from ${JSON.stringify(
        path.join(FEATURE_SETS, `${COMPONENTS}/AIChat/LazyAskAiPanel`),
      )};`,
      `export { default as LazyDashboardCommandPalette } from ${JSON.stringify(
        path.join(
          FEATURE_SETS,
          `${COMPONENTS}/CommandPalette/LazyDashboardCommandPalette`,
        ),
      )};`,
      `export * as PaletteHelpers from ${JSON.stringify(
        path.join(
          FEATURE_SETS,
          `${COMPONENTS}/CommandPalette/DashboardCommandPaletteHelpers`,
        ),
      )};`,
    ],
    serviceName: "Dashboard",
    publicPath: "/dashboard/dist/",
    additionalAlias: { Common: COMMON_ROOT },
    nodePaths: [path.join(COMMON_ROOT, "node_modules")],
    frontendOnlyPackages: DASHBOARD_ONLY_PACKAGES,
  });
}, 300000);

interface LeftOut {
  name: string;
  path: string;
}

const LOADED_WHEN_FETCHED: ReadonlyArray<LeftOut> = [
  { name: "the Ask AI panel", path: `${COMPONENTS}/AIChat/AskAiPanel.tsx` },
  {
    name: "Ask AI's conversation",
    path: `${COMPONENTS}/AIChat/AskAiConversation.tsx`,
  },
  { name: "Ask AI's history", path: `${COMPONENTS}/AIChat/AskAiHistory.tsx` },
  {
    name: "the command palette",
    path: `${COMPONENTS}/CommandPalette/DashboardCommandPalette.tsx`,
  },
  {
    name: "the index of every page the palette searches",
    path: `${COMPONENTS}/CommandPalette/PageSearchIndex.ts`,
  },
  {
    name: "the index of every record's pages",
    path: `${COMPONENTS}/CommandPalette/RecordPageSearchIndex.ts`,
  },
  {
    name: "the palette Common draws",
    path: "UI/Components/CommandPalette/CommandPalette.tsx",
  },
  {
    name: "the catalog of every kind of monitor's alert templates, read by Ask AI's guided-setup links",
    path: "Types/Monitor/Recommendation/MonitorRecommendationCatalog.ts",
  },
];

describe("what the command palette and Ask AI put in every page's first load", () => {
  test("is what stands in for each, their shortcuts and the events every way in sends", () => {
    for (const place of [
      `${COMPONENTS}/AIChat/LazyAskAiPanel.tsx`,
      `${COMPONENTS}/AIChat/AskAiShortcut.ts`,
      `${COMPONENTS}/AIChat/AskAiEvents.ts`,
      `${COMPONENTS}/CommandPalette/LazyDashboardCommandPalette.tsx`,
      `${COMPONENTS}/CommandPalette/CommandPaletteShortcut.ts`,
      `${COMPONENTS}/Shell/ShellSurface.ts`,
    ]) {
      expect(inputsUnder(built!.firstLoad, place)).toHaveLength(1);
    }
  });

  // Without the index: each page index test below holds the helpers to it too.
  test("keeps the palette's helpers, which parts every page draws import", () => {
    expect(
      inputsUnder(
        built!.firstLoad,
        `${COMPONENTS}/CommandPalette/DashboardCommandPaletteHelpers.ts`,
      ),
    ).toHaveLength(1);
  });

  test.each(
    LOADED_WHEN_FETCHED.map((leftOut: LeftOut): [string, LeftOut] => {
      return [leftOut.name, leftOut];
    }),
  )(
    "leaves out %s, which loads in a file of its own",
    (_name: string, leftOut: LeftOut) => {
      expect(inputsUnder(built!.firstLoad, leftOut.path)).toEqual([]);
      expect(inputsUnder(built!.loadedLater, leftOut.path)).toHaveLength(1);
    },
  );
});
