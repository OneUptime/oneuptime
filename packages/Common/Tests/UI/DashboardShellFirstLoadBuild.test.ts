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
 * at once by a way in used before then. App.tsx hands each stand-in its
 * surface, an import() of its own, as an area with its words (#12651).
 *
 * Every page fetches the panel's file, so it brings only what the panel
 * draws: the guided-setup links read the setups' ids (GuidedSetupIds), not
 * the setups, whose rules and words came with them - and with the service
 * setup's, those alert templates. They were 1.9 MB of the file's 2.7 MB
 * before compression; as a browser is sent it, the file and what it brings
 * went from 553,442 bytes to 209,754.
 *
 * The palette's helpers stay in every page's first load: the keyboard
 * shortcuts and Quick Create, which every page draws, import them. They read
 * what an entry of the page index is from PageSearchTypes, not from the
 * index, which would bring the whole index back with them.
 *
 * Built as the Dashboard builds (the shared esbuild config, for
 * production), with the two stand-ins, the import() of each surface App.tsx
 * hands them, and the helpers as the entry (Helpers/FirstLoadBuild). Their
 * sources read "Common/..." and their packages through Common, which is all
 * the Common Test workflow installs - but for the packages below.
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
      // The surfaces, as App.tsx loads them for the stand-ins: each an import() of its own.
      `export const loadAskAiPanel = () => import(${JSON.stringify(
        path.join(FEATURE_SETS, `${COMPONENTS}/AIChat/AskAiPanel`),
      )});`,
      `export const loadDashboardCommandPalette = () => import(${JSON.stringify(
        path.join(
          FEATURE_SETS,
          `${COMPONENTS}/CommandPalette/DashboardCommandPalette`,
        ),
      )});`,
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
];

// What the guided setups are, which Ask AI's panel has no use for.
const NOT_BROUGHT_BY_THE_PANEL: ReadonlyArray<LeftOut> = [
  {
    name: "the website setup's rules and words",
    path: `${COMPONENTS}/GuidedSetup/WebsiteDown/WebsiteDownSetup.ts`,
  },
  {
    name: "the on-call setup's rules and words",
    path: `${COMPONENTS}/GuidedSetup/OnCall/OnCallSetup.ts`,
  },
  {
    name: "the status page setup's rules and words",
    path: `${COMPONENTS}/GuidedSetup/StatusPage/StatusPageSetup.ts`,
  },
  {
    name: "the service setup's rules and words",
    path: `${COMPONENTS}/GuidedSetup/Telemetry/TelemetrySetup.ts`,
  },
  {
    name: "the catalog of every kind of monitor's alert templates the service setup reads",
    path: "Types/Monitor/Recommendation/MonitorRecommendationCatalog.ts",
  },
  {
    name: "any kind of monitor's alert templates",
    path: "AlertTemplates.ts",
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

describe("what Ask AI's panel brings when every page fetches it", () => {
  // So the cases below do not pass on a build without the links.
  test("is the guided-setup links its cards draw, with the setups' ids", () => {
    for (const place of [
      `${COMPONENTS}/GuidedSetup/AskAiGuidedSetupLinks.ts`,
      `${COMPONENTS}/GuidedSetup/GuidedSetupIds.ts`,
    ]) {
      expect(inputsUnder(built!.firstLoad, place)).toEqual([]);
      expect(inputsUnder(built!.loadedLater, place)).toHaveLength(1);
    }
  });

  test.each(
    NOT_BROUGHT_BY_THE_PANEL.map((leftOut: LeftOut): [string, LeftOut] => {
      return [leftOut.name, leftOut];
    }),
  )("leaves out %s", (_name: string, leftOut: LeftOut) => {
    expect(inputsUnder(built!.firstLoad, leftOut.path)).toEqual([]);
    expect(inputsUnder(built!.loadedLater, leftOut.path)).toEqual([]);
  });
});
