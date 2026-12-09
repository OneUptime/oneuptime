import { beforeAll, describe, expect, test } from "@jest/globals";
import path from "path";
import {
  buildFirstLoad,
  FirstLoadBuild,
  inputsUnder,
} from "../Helpers/FirstLoadBuild";

const COMMON_ROOT: string = path.resolve(__dirname, "..", "..");

/*
 * WHAT THE MODULES THAT FINGERPRINT WITH SHA-256 LOAD BEFORE A PAGE DRAWS.
 *
 * The Dashboard's header counts a project's open data-security issues
 * (DataSecurityIssue), so every page of the Dashboard loads the model and
 * the data-security types it reads, which fingerprint OneUptime AI's
 * answers - as approvals, scrub rules and the data-type candidates do -
 * with sha256Hex. They imported it from the fix's plan fingerprint
 * (Types/AutoRemediation/RemediationPlanFingerprint), and with it every
 * fix's plan: each command a fix runs, each change through an MCP server,
 * and, since #13301, the compensating actions that undo one and the
 * telemetry baselines they are checked against - some 8 KiB of a project's
 * home as a browser is sent it over https. sha256Hex is a module of its own
 * (Utils/DataSecurity/Sha256Hex), beside the SHA-256 it reads, and a fix's
 * plan is not built from these modules at all.
 *
 * Built as the Dashboard builds (the shared esbuild config, for
 * production), with these modules as the entry (Helpers/FirstLoadBuild).
 * packages/Common/Scripts/first-load-budgets.js holds the real pages to
 * the same reading in CI.
 */
const FINGERPRINTING_MODULES: ReadonlyArray<string> = [
  "Models/DatabaseModels/DataSecurityIssue",
  "Types/DataSecurity/DataSecurityIssueAnalysis",
  "Types/DataSecurity/DataSecurityIssueGroup",
  "Types/DataSecurity/DataSecurityIssueGroupFix",
  "Types/DataSecurity/DataStoreFindingVerdict",
  "Types/DataSecurity/TelemetryLeakFix",
  "Types/DataSecurity/DataSecurityAi",
  "Types/DataSecurity/RecordOfProcessing",
  "Types/DataSecurity/ComplianceFacts",
  "Types/Approval/UnifiedApproval",
  "Types/Telemetry/ScrubRuleProof",
  "Utils/DataSecurity/DataTypeCandidates",
];

interface LeftOut {
  name: string;
  // Part of the path of every module of it, as the metafile names inputs.
  path: string;
}

const NOT_BUILT: ReadonlyArray<LeftOut> = [
  {
    name: "a fix's plan fingerprint",
    path: "Types/AutoRemediation/RemediationPlanFingerprint.ts",
  },
  {
    name: "the commands a fix runs",
    path: "Types/AutoRemediation/AiRemediationCommandPlan.ts",
  },
  {
    name: "the changes a fix makes through an MCP server",
    path: "Types/AutoRemediation/ExternalMcpToolCallPlan.ts",
  },
  {
    name: "the compensating actions that undo a fix (#13301)",
    path: "Types/AutoRemediation/CompensatingAction.ts",
  },
  {
    name: "the telemetry baselines a fix is checked against (#13301)",
    path: "Types/AutoRemediation/TelemetryVerificationBaseline.ts",
  },
];

let built: FirstLoadBuild | null = null;

beforeAll(() => {
  built = buildFirstLoad({
    entryLines: FINGERPRINTING_MODULES.map(
      (module: string, index: number): string => {
        return `export * as Module${index} from ${JSON.stringify(
          path.join(COMMON_ROOT, module),
        )};`;
      },
    ),
    serviceName: "Dashboard",
    publicPath: "/dashboard/dist/",
  });
}, 300000);

describe("what the modules that fingerprint with SHA-256 put in the first load", () => {
  test("is those modules, with sha256Hex and the SHA-256 it reads", () => {
    for (const module of [
      ...FINGERPRINTING_MODULES.map((each: string): string => {
        return `${each}.ts`;
      }),
      "Utils/DataSecurity/Sha256Hex.ts",
      "Utils/DataSecurity/Sha256.ts",
    ]) {
      expect([module, inputsUnder(built!.firstLoad, module).length]).toEqual([
        module,
        1,
      ]);
    }
  });

  test.each(
    NOT_BUILT.map((leftOut: LeftOut): [string, LeftOut] => {
      return [leftOut.name, leftOut];
    }),
  )("does not build %s at all", (_name: string, leftOut: LeftOut) => {
    expect(
      inputsUnder([...built!.firstLoad, ...built!.loadedLater], leftOut.path),
    ).toEqual([]);
  });
});
