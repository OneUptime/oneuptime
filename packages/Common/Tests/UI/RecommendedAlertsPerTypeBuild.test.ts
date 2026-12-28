import { beforeAll, describe, expect, test } from "@jest/globals";
import path from "path";
import {
  buildFirstLoad,
  FirstLoadBuild,
  inputsUnder,
} from "../Helpers/FirstLoadBuild";
import { MonitorRecommendationResourceType } from "../../Types/Monitor/Recommendation/MonitorRecommendationTypes";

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
 * WHAT THE PARTS THAT OFFER ONE TYPE'S RECOMMENDED ALERTS BRING (#12734).
 *
 * The Recommendations entry of a resource's side menu counts what is
 * recommended for it, the banner above seven lists and the dialogs that
 * connect a resource offer their baseline alerts, a resource's
 * Recommendations tab lists them and a part's alerts card reads which are
 * on. Each loads its code once its page has drawn (#12704), and that code
 * used to bring the recommendation catalog with every monitor type's alert
 * templates, and the registry with every type's readers: about 1.3 MB
 * minified on a Hosts page, to count or offer one type's. Now each loads
 * one type's catalog and registry entries when it counts or offers it
 * (MonitorRecommendationCatalogLoader, RecommendationResourceRegistryLoader,
 * FleetBaselineRecommendationsLoader).
 *
 * Built as the Dashboard builds (Helpers/FirstLoadBuild), with these parts
 * as the entry: what the entry holds is what each brings when it first
 * counts or offers, before it asks for a type; what loads later is a type's.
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

// The parts that count or offer one type's recommended alerts, as their pages load them.
const PARTS: ReadonlyArray<string> = [
  "Components/Recommendations/RecommendationsSideMenuCount.ts",
  "Components/Recommendations/FleetBaselineAlertsBannerBody.tsx",
  "Components/Recommendations/FleetBaselineAlertsPanelBody.tsx",
  "Components/Recommendations/FleetBaselineAlertsUtil.ts",
  "Components/Recommendations/FleetBaselineDetection.ts",
  "Components/Recommendations/RecommendationsPageBody.tsx",
  "Components/ResourcePart/ResourcePartAlertCoverage.ts",
];

// A monitor type's alert templates: Common/Types/Monitor/<Type>AlertTemplates.ts.
const ALERT_TEMPLATES_MODULE: RegExp =
  /Types\/Monitor\/[A-Za-z]+AlertTemplates\.ts$/;

// One type's entry of the catalog, and of the registry.
const CATALOG_TYPE_MODULE: RegExp =
  /Recommendation\/Catalog\/[A-Za-z]+Recommendations\.ts$/;
const REGISTRY_TYPE_MODULE: RegExp =
  /ResourceTypes\/[A-Za-z]+RecommendationResource\.ts$/;

const ALL_TYPES: Array<MonitorRecommendationResourceType> = Object.values(
  MonitorRecommendationResourceType,
);

let built: FirstLoadBuild | null = null;
let cloudAccountCount: FirstLoadBuild | null = null;

function buildOf(modules: ReadonlyArray<string>): FirstLoadBuild {
  return buildFirstLoad({
    entryLines: modules.map((module: string, index: number): string => {
      return `export * as Part${index} from ${JSON.stringify(
        path.join(DASHBOARD, module.replace(/\.tsx?$/, "")),
      )};`;
    }),
    serviceName: "Dashboard",
    publicPath: "/dashboard/dist/",
    additionalAlias: { Common: COMMON_ROOT },
    nodePaths: [path.join(COMMON_ROOT, "node_modules")],
    frontendOnlyPackages: DASHBOARD_ONLY_PACKAGES,
  });
}

beforeAll(() => {
  built = buildOf(PARTS);
  cloudAccountCount = buildOf([
    "Components/Recommendations/CloudAccountRecommendationsMenuCount.ts",
  ]);
}, 600000);

describe("what the parts that offer one type's recommended alerts bring", () => {
  // So the cases below do not pass on a build that left the parts out.
  test.each(
    PARTS.map((module: string): [string] => {
      return [module];
    }),
  )("holds %s", (module: string) => {
    expect(
      inputsUnder(built!.firstLoad, `Dashboard/src/${module}`),
    ).toHaveLength(1);
  });

  test("brings no monitor type's alert templates", () => {
    expect(
      built!.firstLoad.filter((input: string): boolean => {
        return ALERT_TEMPLATES_MODULE.test(input);
      }),
    ).toEqual([]);
  });

  test("brings neither the whole catalog nor the whole registry", () => {
    expect(
      inputsUnder(
        built!.firstLoad,
        "Types/Monitor/Recommendation/MonitorRecommendationCatalog.ts",
      ),
    ).toEqual([]);
    expect(
      inputsUnder(
        built!.firstLoad,
        "Components/Recommendations/RecommendationResourceRegistry.ts",
      ),
    ).toEqual([]);
    // Nor any type's entry of either, until that type is asked for.
    expect(
      built!.firstLoad.filter((input: string): boolean => {
        return (
          CATALOG_TYPE_MODULE.test(input) || REGISTRY_TYPE_MODULE.test(input)
        );
      }),
    ).toEqual([]);
  });

  test.each(
    ALL_TYPES.map((resourceType: MonitorRecommendationResourceType) => {
      return [resourceType];
    }),
  )(
    "loads %s's catalog and registry entries when that type is asked for",
    (resourceType: MonitorRecommendationResourceType) => {
      expect(
        inputsUnder(
          built!.loadedLater,
          `Types/Monitor/Recommendation/Catalog/${resourceType}Recommendations.ts`,
        ),
      ).toHaveLength(1);
      expect(
        inputsUnder(
          built!.loadedLater,
          `Components/Recommendations/ResourceTypes/${resourceType}RecommendationResource.ts`,
        ),
      ).toHaveLength(1);
    },
  );

  test("a cloud account's count brings the cloud templates and no other type's", () => {
    expect(
      cloudAccountCount!.firstLoad
        .filter((input: string): boolean => {
          return ALERT_TEMPLATES_MODULE.test(input);
        })
        .map((input: string): string => {
          return path.basename(input);
        }),
    ).toEqual(["CloudAlertTemplates.ts"]);
    expect(
      inputsUnder(
        cloudAccountCount!.firstLoad,
        "Types/Monitor/Recommendation/MonitorRecommendationCatalog.ts",
      ),
    ).toEqual([]);
  });
});
