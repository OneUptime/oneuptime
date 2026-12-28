import { beforeAll, describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  buildFirstLoad,
  FirstLoadBuild,
  inputsUnder,
} from "../Helpers/FirstLoadBuild";

const COMMON_ROOT: string = path.resolve(__dirname, "..", "..");
const DASHBOARD: string = path.resolve(
  COMMON_ROOT,
  "..",
  "App",
  "FeatureSet",
  "Dashboard",
  "src",
);

/*
 * WHAT A PAGE THAT OFFERS RECOMMENDED ALERTS LOADS BEFORE IT DRAWS (#12704).
 *
 * The recommended alerts are built from the recommendation catalog, and the
 * catalog imports every monitor type's alert templates: 1.65 MB of source,
 * about 146 KB of a page's first load as a browser is sent it. They used to
 * come with every page that draws something that offers them, and that was
 * nearly every page of the infrastructure, database, cloud, service and
 * data sections:
 *   - a list's Add dialog;
 *   - a list's baseline alerts banner;
 *   - a resource's or a cloud account's side menu, which counts its
 *     recommendations;
 *   - a part's alerts card;
 *   - the Recommendations tabs and the telemetry setup, which their section's
 *     routes hold with every other page of the section.
 * Each of these loads the catalog when it first draws or counts now, and
 * then only the entry of the resource type it offers, with that type's
 * templates (MonitorRecommendationCatalogLoader, #12734): no page loads the
 * whole catalog any more.
 *
 * Built as the Dashboard builds (the shared esbuild config, for production),
 * with the modules below as the entry (Helpers/FirstLoadBuild), as
 * MonitorStepFormsFirstLoadBuild builds a monitor's step.
 * packages/Common/Scripts/first-load-budgets.js reads the real pages the
 * same way.
 */

// What the Dashboard installs and Common does not: an empty module where it is not installed.
const DASHBOARD_ONLY_PACKAGES: ReadonlyArray<string> = [
  "@stripe/react-stripe-js",
  "@stripe/stripe-js",
  "i18next-browser-languagedetector",
  "jspdf",
  "jspdf-autotable",
  "rrweb",
];

// The pages and parts that offer recommended alerts, as pages draw them.
const DRAWN: ReadonlyArray<string> = [
  "Components/ResourceOnboarding/AddResourceModal.tsx",
  "Components/HostCollector/AddHostModal.tsx",
  "Components/DatabaseServer/DatabaseAddedModal.tsx",
  "Components/DataObservability/ConnectDatabaseModal.tsx",
  "Components/Cloud/Connect/CloudConnectionFormModal.tsx",
  "Components/Recommendations/FleetBaselineAlertsBanner.tsx",
  "Components/Recommendations/RecommendationsSideMenuItem.tsx",
  "Components/Recommendations/CloudAccountRecommendationsMenuItem.tsx",
  "Components/Recommendations/RecommendationsPage.tsx",
  "Components/ResourcePart/ResourcePartAlertsCard.tsx",
  "Pages/Database/Databases.tsx",
  "Pages/Cloud/MonitoredResources.tsx",
  "Pages/Cloud/Accounts/View/Recommendations.tsx",
  "Pages/Service/GuidedSetup.tsx",
];

// A monitor type's alert templates: Common/Types/Monitor/<Type>AlertTemplates.ts.
const ALERT_TEMPLATES_MODULE: RegExp =
  /Types\/Monitor\/[A-Za-z]+AlertTemplates\.ts$/;

interface LeftOut {
  name: string;
  // From packages/: where it is, and how the build names it.
  file: string;
  input: string;
}

// What only offering the alerts needs, and so loads when they are offered.
const LOADED_WHEN_OFFERED: ReadonlyArray<LeftOut> = [
  {
    name: "a resource type's recommendations, the catalog's host entry",
    file: "Common/Types/Monitor/Recommendation/Catalog/HostRecommendations.ts",
    input: "Types/Monitor/Recommendation/Catalog/HostRecommendations.ts",
  },
  {
    name: "the fleet-wide alerts' builder",
    file: "Common/Types/Monitor/Recommendation/FleetAlertPolicyBuilder.ts",
    input: "Types/Monitor/Recommendation/FleetAlertPolicyBuilder.ts",
  },
  {
    name: "OpenStack's alert templates, the largest",
    file: "Common/Types/Monitor/OpenStackAlertTemplates.ts",
    input: "Types/Monitor/OpenStackAlertTemplates.ts",
  },
  {
    name: "the cloud alert templates",
    file: "Common/Types/Monitor/CloudAlertTemplates.ts",
    input: "Types/Monitor/CloudAlertTemplates.ts",
  },
  {
    name: "the baseline alerts' panel",
    file: "App/FeatureSet/Dashboard/src/Components/Recommendations/FleetBaselineAlertsPanelBody.tsx",
    input: "Components/Recommendations/FleetBaselineAlertsPanelBody.tsx",
  },
  {
    name: "the baseline alerts' banner",
    file: "App/FeatureSet/Dashboard/src/Components/Recommendations/FleetBaselineAlertsBannerBody.tsx",
    input: "Components/Recommendations/FleetBaselineAlertsBannerBody.tsx",
  },
  {
    name: "the side menu's count",
    file: "App/FeatureSet/Dashboard/src/Components/Recommendations/RecommendationsSideMenuCount.ts",
    input: "Components/Recommendations/RecommendationsSideMenuCount.ts",
  },
  {
    name: "a cloud account's side menu count",
    file: "App/FeatureSet/Dashboard/src/Components/Recommendations/CloudAccountRecommendationsMenuCount.ts",
    input: "Components/Recommendations/CloudAccountRecommendationsMenuCount.ts",
  },
  {
    name: "a Recommendations tab's body",
    file: "App/FeatureSet/Dashboard/src/Components/Recommendations/RecommendationsPageBody.tsx",
    input: "Components/Recommendations/RecommendationsPageBody.tsx",
  },
  {
    name: "the recommendations of a Recommendations tab",
    file: "App/FeatureSet/Dashboard/src/Components/Recommendations/MonitorRecommendations.tsx",
    input: "Components/Recommendations/MonitorRecommendations.tsx",
  },
  {
    name: "how a cloud resource is read, which reads the cloud templates",
    file: "App/FeatureSet/Dashboard/src/Components/Recommendations/ResourceTypes/CloudResourceRecommendationResource.ts",
    input:
      "Components/Recommendations/ResourceTypes/CloudResourceRecommendationResource.ts",
  },
  {
    name: "the telemetry setup's steps",
    file: "App/FeatureSet/Dashboard/src/Components/GuidedSetup/Telemetry/TelemetryGuidedSetup.tsx",
    input: "Components/GuidedSetup/Telemetry/TelemetryGuidedSetup.tsx",
  },
];

let built: FirstLoadBuild | null = null;

beforeAll(() => {
  built = buildFirstLoad({
    entryLines: DRAWN.map((module: string, index: number): string => {
      return `export { default as Drawn${index} } from ${JSON.stringify(
        path.join(DASHBOARD, module.replace(/\.tsx?$/, "")),
      )};`;
    }),
    serviceName: "Dashboard",
    publicPath: "/dashboard/dist/",
    additionalAlias: { Common: COMMON_ROOT },
    nodePaths: [path.join(COMMON_ROOT, "node_modules")],
    frontendOnlyPackages: DASHBOARD_ONLY_PACKAGES,
  });
}, 300000);

describe("what a page that offers recommended alerts loads before it draws", () => {
  // So the cases below do not pass on a build that left the pages out.
  test.each(
    DRAWN.map((module: string): [string] => {
      return [module];
    }),
  )("holds %s, as the page draws it", (module: string) => {
    expect(
      inputsUnder(built!.firstLoad, `Dashboard/src/${module}`),
    ).toHaveLength(1);
  });

  test.each(
    LOADED_WHEN_OFFERED.map((leftOut: LeftOut): [string, LeftOut] => {
      return [leftOut.name, leftOut];
    }),
  )(
    "leaves out %s, loaded when the alerts are offered",
    (_name: string, leftOut: LeftOut) => {
      // Where it is still: a file that moved would leave it out of any build.
      expect(fs.existsSync(path.join(COMMON_ROOT, "..", leftOut.file))).toBe(
        true,
      );
      expect(inputsUnder(built!.firstLoad, leftOut.input)).toEqual([]);
      expect(inputsUnder(built!.loadedLater, leftOut.input)).toHaveLength(1);
    },
  );

  /*
   * Each part loads one resource type's entries, with its templates
   * (#12734): the whole catalog and the whole registry, with every type's
   * templates and readers, are loaded by none of them, then or later.
   */
  test.each([
    [
      "the whole recommendation catalog",
      "Types/Monitor/Recommendation/MonitorRecommendationCatalog.ts",
    ],
    [
      "the whole registry the tabs read a resource with",
      "Components/Recommendations/RecommendationResourceRegistry.ts",
    ],
  ])("never loads %s", (_name: string, input: string) => {
    expect(inputsUnder(built!.firstLoad, input)).toEqual([]);
    expect(inputsUnder(built!.loadedLater, input)).toEqual([]);
  });

  test("holds no alert templates but the database's, which its pages read themselves", () => {
    const templates: Array<string> = built!.firstLoad
      .filter((input: string): boolean => {
        return ALERT_TEMPLATES_MODULE.test(input);
      })
      .map((input: string): string => {
        return path.basename(input);
      });

    /*
     * The database list judges a database's health by its engine's alert
     * lines (DatabaseHealth), and the dialog after one is added shows its
     * engine's documentation from the same module; nothing here reads
     * another type's.
     */
    expect(templates).toEqual(["DatabaseAlertTemplates.ts"]);
  });
});
