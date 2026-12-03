import { beforeAll, describe, expect, test } from "@jest/globals";
import fs from "fs";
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
 * WHAT A RECORD'S SECURITY EVENTS TAB AND ITS SECURITY CARD LOAD (#12636).
 *
 * A host's, a cluster's, a device's, a service's - every kind of record's -
 * pages read what Security Events found about the record through
 * SecurityCaseApi: the Security card on its overview, its Security Events
 * tab. The API held the Security Overview's setup calls too, which read
 * their answers with the setup model, and the model looks the recommended
 * rules up in the detection rule library. So the model and the library
 * came with every page of those records' routes before it could draw - the
 * library alone 115 KB before compression - though only the Overview makes
 * those calls. They are SecuritySetupApi's now, beside the model
 * (SecuritySetupApiCalls.test.ts), and a record's page loads its card when
 * the card draws (SecurityConnectionsWiring.test.ts).
 *
 * Built as the Dashboard builds (the shared esbuild config, for
 * production), with the tab, the card and the API as the entry
 * (Helpers/FirstLoadBuild). Their sources read "Common/..." and their
 * packages through Common, which is all the Common Test workflow installs.
 * packages/Common/Scripts/first-load-budgets.js reads the real pages the
 * same way.
 */
const ENTRY_MODULES: ReadonlyArray<string> = [
  `${COMPONENTS}/ResourceSecurity/ResourceSecurityEventsPage.tsx`,
  `${COMPONENTS}/SecurityConnections/ResourceSecurityCard.tsx`,
  `${COMPONENTS}/SecurityCase/SecurityCaseApi.ts`,
];

interface LeftOut {
  name: string;
  // From packages/: where it is, and how the build names it.
  file: string;
  input: string;
}

const ONLY_THE_OVERVIEW_LOADS: ReadonlyArray<LeftOut> = [
  {
    name: "the setup's calls",
    file: `App/FeatureSet/${COMPONENTS}/SecurityOverview/SecuritySetupApi.ts`,
    input: `${COMPONENTS}/SecurityOverview/SecuritySetupApi.ts`,
  },
  {
    name: "the setup model the calls read their answers with",
    file: `App/FeatureSet/${COMPONENTS}/SecurityOverview/SecuritySetupModel.ts`,
    input: `${COMPONENTS}/SecurityOverview/SecuritySetupModel.ts`,
  },
  {
    name: "what reads the recommended rules a project has not added",
    file: "Common/Utils/SecurityEvent/RecommendedDetectionRules.ts",
    input: "Utils/SecurityEvent/RecommendedDetectionRules.ts",
  },
  {
    name: "the detection rule library it looks them up in",
    file: "Common/Types/SecurityEvent/DetectionRuleLibrary.ts",
    input: "Types/SecurityEvent/DetectionRuleLibrary.ts",
  },
];

let built: FirstLoadBuild | null = null;

beforeAll(() => {
  built = buildFirstLoad({
    entryLines: ENTRY_MODULES.map((module: string, index: number): string => {
      return `export { default as Module${index} } from ${JSON.stringify(
        path.join(FEATURE_SETS, module.replace(/\.tsx?$/, "")),
      )};`;
    }),
    serviceName: "Dashboard",
    publicPath: "/dashboard/dist/",
    additionalAlias: { Common: COMMON_ROOT },
    nodePaths: [path.join(COMMON_ROOT, "node_modules")],
  });
}, 300000);

describe("what a record's Security Events tab and its Security card load", () => {
  // So the cases below do not pass on a build that left the entry out.
  test("is the tab, the card and the API both read through, in the first load", () => {
    for (const module of ENTRY_MODULES) {
      expect(inputsUnder(built!.firstLoad, module)).toHaveLength(1);
    }
  });

  test.each(
    ONLY_THE_OVERVIEW_LOADS.map((leftOut: LeftOut): [string, LeftOut] => {
      return [leftOut.name, leftOut];
    }),
  )(
    "leaves out %s, which only the Security Overview's pages load",
    (_name: string, leftOut: LeftOut) => {
      // Where it is still: a file that moved would leave it out of any build.
      expect(fs.existsSync(path.join(COMMON_ROOT, "..", leftOut.file))).toBe(
        true,
      );
      expect(inputsUnder(built!.firstLoad, leftOut.input)).toEqual([]);
      expect(inputsUnder(built!.loadedLater, leftOut.input)).toEqual([]);
    },
  );
});
