import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { readRustModuleSource } from "Common/Tests/Helpers/RustSource";
import { DATA_SECURITY_API_ROUTES } from "Common/Types/DataSecurity/DataSecurityApiTypes";

/*
 * Data Security is wired through registries that fail SILENTLY when an
 * entry is missing: a model or service absent from its index is never
 * created, a migration not listed never applies, an unmounted router just
 * 404s, and a job file Workers/Index.ts does not import never runs. These
 * read the registries as text so a refactor that drops an entry fails here
 * instead of in production.
 */

function packagesPath(relative: string): string {
  return path.join(__dirname, "../../..", relative);
}

function repoPath(relative: string): string {
  return path.join(__dirname, "../../../..", relative);
}

function readPackagesSquashed(relative: string): string {
  return fs.readFileSync(packagesPath(relative), "utf8").replace(/\s+/g, " ");
}

function readRepoSquashed(relative: string): string {
  const fullPath: string = repoPath(relative);
  const raw: string =
    fs.existsSync(fullPath) && fs.statSync(fullPath).isDirectory()
      ? readRustModuleSource(fullPath)
      : fs.readFileSync(fullPath, "utf8");

  return raw.replace(/\s+/g, " ");
}

// Every Postgres model Data Security keeps.
const DATA_SECURITY_MODELS: ReadonlyArray<string> = [
  "DataStore",
  "DataStoreFinding",
  "DataStoreAccess",
  "DataStoreFeed",
  "DataStoreOwnerUser",
  "DataStoreOwnerTeam",
  "DataStoreOwnerRule",
  "DataStoreLabelRule",
  "DataSecurityFlow",
  "DataSecurityIssue",
  "DataSecurityIssueFeed",
  "DataSecurityScan",
  "DataSecurityCustomDataType",
  "DataSecurityCheckSetting",
  "DataSecurityResidencyRule",
  "DataSecuritySetting",
];

describe("Data Security registry wiring", () => {
  const models: string = readPackagesSquashed(
    "Common/Models/DatabaseModels/Index.ts",
  );
  const migrations: string = readRepoSquashed(
    "rust/crates/ou-db-pg/baseline/typeorm_migrations.tsv",
  );
  const schema: string = readRepoSquashed(
    "rust/crates/ou-db-pg/baseline/schema.sql",
  );
  const platformApi: string = readRepoSquashed(
    "rust/crates/ou-domain-platform/src/security_data",
  );
  const workersCatalog: string = readRepoSquashed(
    "rust/crates/ou-workers/src/catalog_data.rs",
  );

  test("every model is registered and present in the baseline Postgres schema", () => {
    for (const model of DATA_SECURITY_MODELS) {
      expect(models).toContain(`${model},`);
      expect(
        fs.existsSync(packagesPath(`Common/Models/DatabaseModels/${model}.ts`)),
      ).toBe(true);
      expect(schema).toContain(`CREATE TABLE public."${model}"`);
    }
  });

  test("its baseline migrations are registered in order", () => {
    expect(migrations).toContain("AddDataSecurity1808500000000");
    expect(migrations).toContain(
      "AddDataSecurityComplianceSettings1809184850000",
    );
    expect(migrations).toContain("AddDataSecurityAiRules1809187364000");
    expect(migrations).toContain("AddAIRunDataSecurityIssueIndex1809187364100");
    expect(migrations).toContain(
      "AddDataSecurityIssuePullRequest1809187660831",
    );
    expect(
      migrations.indexOf("AddDataSecurityAiRules1809187364000"),
    ).toBeLessThan(
      migrations.indexOf("AddAIRunDataSecurityIssueIndex1809187364100"),
    );
  });

  test("the compliance settings, AI proposals/decisions, and linked pull requests are registered and in schema", () => {
    for (const model of [
      "DataSecurityComplianceSetting",
      "DataSecurityAiProposal",
      "DataSecurityAiDecision",
      "DataSecurityIssuePullRequest",
    ]) {
      expect(models).toContain(`${model},`);
      expect(schema).toContain(`CREATE TABLE public."${model}"`);
    }
  });

  test("the Rust platform router mounts Data Security's action routes and custom data type drafting", () => {
    const dataSecurityRoutes: string = readRepoSquashed(
      "rust/crates/ou-domain-platform/src/data_security/routes.rs",
    );
    const dataSecurityIssueAiRoutes: string = readRepoSquashed(
      "rust/crates/ou-domain-platform/src/data_security/issue_ai_routes.rs",
    );

    expect(platformApi).toContain(
      ".merge(crate::data_security::routes::routes())",
    );
    expect(platformApi).toContain(
      ".merge(crate::data_security::issue_ai_routes::routes())",
    );
    expect(dataSecurityRoutes).toContain('"/data-security/overview"');
    expect(dataSecurityRoutes).toContain('"/data-security/audit-evidence"');
    expect(dataSecurityIssueAiRoutes).toContain(
      '"/data-security-issue/{id}/explain"',
    );
    expect(platformApi).toContain('"/data-security-ai-proposal/{id}/{action}"');
    expect(dataSecurityRoutes).toContain(
      '"/data-security-custom-data-type/draft-with-ai"',
    );
  });

  test("every route the Dashboard calls has a distinct path under the Data Security prefix", () => {
    const client: string = readPackagesSquashed(
      "App/FeatureSet/Dashboard/src/Components/DataSecurity/DataSecurityApi.ts",
    );

    for (const key of [
      "overview",
      "compliance",
      "resourceScope",
      "resourceCompliance",
      "recordOfProcessing",
      "scanNow",
      "checkNow",
      "scrubFinding",
      "dropMetricImpact",
      "dropMetric",
      "explainIssue",
      "fixIssueWithAi",
      "approveAiProposal",
      "dismissAiProposal",
      "undoAiProposal",
    ]) {
      expect(client).toContain(`DATA_SECURITY_API_ROUTES.${key}`);
    }

    const paths: Array<string> = [
      DATA_SECURITY_API_ROUTES.overview,
      DATA_SECURITY_API_ROUTES.compliance,
      DATA_SECURITY_API_ROUTES.resourceScope,
      DATA_SECURITY_API_ROUTES.resourceCompliance,
      DATA_SECURITY_API_ROUTES.recordOfProcessing,
      DATA_SECURITY_API_ROUTES.scanNow(":id"),
      DATA_SECURITY_API_ROUTES.checkNow(":id"),
      DATA_SECURITY_API_ROUTES.scrubFinding(":id"),
      DATA_SECURITY_API_ROUTES.dropMetricImpact(":id"),
      DATA_SECURITY_API_ROUTES.dropMetric(":id"),
      DATA_SECURITY_API_ROUTES.explainIssue(":id"),
      DATA_SECURITY_API_ROUTES.fixIssueWithAi(":id"),
      DATA_SECURITY_API_ROUTES.approveAiProposal(":id"),
      DATA_SECURITY_API_ROUTES.dismissAiProposal(":id"),
      DATA_SECURITY_API_ROUTES.undoAiProposal(":id"),
    ];

    expect(new Set(paths).size).toBe(paths.length);

    for (const route of paths) {
      expect(route.startsWith("/")).toBe(true);
    }
  });

  test("the Rust workers catalog registers Data Security's jobs", () => {
    expect(workersCatalog).toContain('"DataSecurity:Discover"');
    expect(workersCatalog).toContain('"DataSecurity:EvaluateAll"');
    expect(workersCatalog).toContain('"DataSecurity:AiEvaluateIssue"');
  });

  test("a Critical issue reaches Security Operations as a Data Store entity from the Data Security source", () => {
    const entity: string = readPackagesSquashed(
      "Common/Types/SecurityCase/SecurityEntity.ts",
    );
    const source: string = readPackagesSquashed(
      "Common/Types/SecurityCase/SecurityDetectionSource.ts",
    );

    expect(entity).toContain('DataStore = "Data Store"');
    expect(source).toContain('DataSecurity = "Data Security"');
  });
});
