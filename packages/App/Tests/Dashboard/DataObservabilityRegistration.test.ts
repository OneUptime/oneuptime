import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { readRustModuleSource } from "Common/Tests/Helpers/RustSource";
import { DATA_OBSERVABILITY_API_ROUTES } from "Common/Types/DataObservability/DataObservabilityApiTypes";

/*
 * Data Observability is wired through registries that fail SILENTLY when an
 * entry is missing: a model or service absent from its index is never
 * created, a migration not listed never applies, an unmounted router just
 * 404s, a job file nothing imports never runs, and a probe that does not
 * declare its capability is handed no work. These read the registries as
 * text so a refactor that drops an entry fails here instead of in
 * production.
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

// A Rust routes file with each `.route(` followed by its path, however rustfmt broke the line.
function readRoutesSquashed(relative: string): string {
  return readRepoSquashed(relative).split(".route( ").join(".route(");
}

const DATA_OBSERVABILITY_MODELS: ReadonlyArray<string> = [
  "DataAsset",
  "DataAssetFeed",
];

const SCHEMA_SQL: string = "rust/crates/ou-db-pg/baseline/schema.sql";
const MIGRATIONS_TSV: string =
  "rust/crates/ou-db-pg/baseline/typeorm_migrations.tsv";
const SECURITY_DATA_RS: string =
  "rust/crates/ou-domain-platform/src/security_data";
// Data Observability's own routes, which security_data/mod.rs merges.
const DATA_OBSERVABILITY_ROUTES_RS: string =
  "rust/crates/ou-domain-platform/src/data_observability/store_routes.rs";
const DATA_OBSERVABILITY_LINEAGE_ROUTES_RS: string =
  "rust/crates/ou-domain-platform/src/data_observability/lineage/routes.rs";
// The BI tools' routes, which security_data merges too.
const DATA_OBSERVABILITY_BI_ROUTES_RS: string =
  "rust/crates/ou-domain-platform/src/data_observability/bi/routes.rs";
const WORKERS_CATALOG_RS: string = "rust/crates/ou-workers/src/catalog_data.rs";
const SECONDARY_INGEST_RS: string = "rust/crates/ou-ingest/src/secondary";
const PROBE_INGEST_RS: string = "rust/crates/ou-ingest/src/probe_ingest";
const PROBE_AGENTLESS_RS: string = "rust/crates/ou-probe/src/agentless.rs";
const PROBE_DAEMON_RS: string = "rust/crates/ou-probe/src/daemon.rs";
const CLI_COMMANDS_RS: string = "rust/crates/ou-cli/src/commands";

describe("Data Observability registry wiring", () => {
  const migrations: string = readRepoSquashed(MIGRATIONS_TSV);
  const schema: string = readRepoSquashed(SCHEMA_SQL);
  const platformApi: string = readRepoSquashed(SECURITY_DATA_RS);
  const dataObservabilityRoutes: string = readRoutesSquashed(
    DATA_OBSERVABILITY_ROUTES_RS,
  );
  const biRoutes: string = readRoutesSquashed(DATA_OBSERVABILITY_BI_ROUTES_RS);
  const workersCatalog: string = readRepoSquashed(WORKERS_CATALOG_RS);

  test("every model is registered and present in the baseline Postgres schema", () => {
    const models: string = readPackagesSquashed(
      "Common/Models/DatabaseModels/Index.ts",
    );

    for (const model of DATA_OBSERVABILITY_MODELS) {
      expect(models).toContain(`${model},`);
      expect(
        fs.existsSync(packagesPath(`Common/Models/DatabaseModels/${model}.ts`)),
      ).toBe(true);
      expect(schema).toContain(`CREATE TABLE public."${model}"`);
    }
  });

  test("its baseline migrations are registered in order", () => {
    expect(migrations).toContain("AddDataObservability1808910000000");
    expect(migrations).toContain("AddDataObservabilityStoreIndex1808910100000");
    expect(
      migrations.indexOf("AddDataObservability1808910000000"),
    ).toBeLessThan(
      migrations.indexOf("AddDataObservabilityStoreIndex1808910100000"),
    );
  });

  test("the assets' Rust API routes are mounted", () => {
    expect(platformApi).toContain(
      ".merge(crate::data_observability::store_routes::routes())",
    );
    for (const route of [
      DATA_OBSERVABILITY_API_ROUTES.overview,
      DATA_OBSERVABILITY_API_ROUTES.stores,
      DATA_OBSERVABILITY_API_ROUTES.connectStore,
      DATA_OBSERVABILITY_API_ROUTES.collectNow("{id}"),
      DATA_OBSERVABILITY_API_ROUTES.storeWatch("{id}"),
      DATA_OBSERVABILITY_API_ROUTES.watchedTables,
    ]) {
      expect(dataObservabilityRoutes).toContain(`.route("${route}",`);
    }

    const paths: Array<string> = [
      DATA_OBSERVABILITY_API_ROUTES.overview,
      DATA_OBSERVABILITY_API_ROUTES.stores,
      DATA_OBSERVABILITY_API_ROUTES.connectStore,
      DATA_OBSERVABILITY_API_ROUTES.collectNow(":id"),
    ];

    expect(new Set(paths).size).toBe(paths.length);
  });

  test("table usage - model, baseline migration, schema and discovery jobs - is wired", () => {
    expect(
      readPackagesSquashed("Common/Models/DatabaseModels/Index.ts"),
    ).toContain("DataAssetUsage,");
    expect(migrations).toContain("AddDataAssetUsage1808991300000");
    expect(schema).toContain('CREATE TABLE public."DataAssetUsage"');
    expect(workersCatalog).toContain('"DataObservability:DiscoverTableUsage"');
    expect(workersCatalog).toContain(
      '"DataObservability:DiscoverTableUsageForProjects"',
    );
  });

  test("data checks - model, baseline migration, schema and Rust routes - are wired", () => {
    expect(
      readPackagesSquashed("Common/Models/DatabaseModels/Index.ts"),
    ).toContain("DataCheck,");
    expect(migrations).toContain("AddDataChecks1808991400000");
    expect(schema).toContain('CREATE TABLE public."DataCheck"');
    for (const route of [
      DATA_OBSERVABILITY_API_ROUTES.checkRunNow("{id}"),
      DATA_OBSERVABILITY_API_ROUTES.checkAlert("{id}"),
    ]) {
      expect(dataObservabilityRoutes).toContain(`.route("${route}",`);
    }
    expect(platformApi).toContain(
      `"${DATA_OBSERVABILITY_API_ROUTES.checkApply}",`,
    );
  });

  test("pipelines from OpenLineage - models, baseline migration, schema and ingest route - are wired", () => {
    const models: string = readPackagesSquashed(
      "Common/Models/DatabaseModels/Index.ts",
    );

    for (const model of [
      "DataPipeline",
      "DataPipelineRun",
      "DataAssetLineage",
    ]) {
      expect(models).toContain(`${model},`);
      expect(schema).toContain(`CREATE TABLE public."${model}"`);
    }

    expect(migrations).toContain("AddDataPipelines1808991500000");
    expect(readRepoSquashed(SECONDARY_INGEST_RS)).toContain(
      '"/openlineage/api/v1/lineage"',
    );
  });

  test("a pipeline's schedule - its baseline migration, columns and worker job - is wired", () => {
    expect(migrations).toContain("AddDataPipelineSchedule1808991600000");
    expect(
      migrations.indexOf("AddDataPipelineSchedule1808991600000"),
    ).toBeGreaterThan(migrations.indexOf("AddDataPipelines1808991500000"));
    expect(schema).toContain('"typicalRunDurationInSeconds" integer');
    expect(schema).toContain('"expectedRunIntervalInSeconds" integer');
    expect(schema).toContain('"scheduledAt" timestamp with time zone');
    expect(workersCatalog).toContain(
      '"DataObservability:CheckPipelineSchedules"',
    );
  });

  test("alerts on failed Power BI refreshes - migration, worker job, route and page - are wired", () => {
    expect(migrations).toContain(
      "AddDataBiConnectionRefreshAlerts1809110200000",
    );
    expect(
      migrations.indexOf("AddDataBiConnectionRefreshAlerts1809110200000"),
    ).toBeGreaterThan(
      migrations.indexOf("AddDataDashboardUsageAndRefreshes1809100612000"),
    );
    expect(schema).toContain('"alertOnFailedRefreshes" boolean DEFAULT false');
    expect(schema).toContain('"refreshMonitorId" uuid');
    expect(schema).toContain('"failedRefreshes" jsonb');
    expect(workersCatalog).toContain('"DataObservability:CheckBiRefreshes"');

    expect(DATA_OBSERVABILITY_API_ROUTES.biRefreshAlert("abc")).toBe(
      "/data-observability/bi-connections/abc/refresh-alert",
    );
    expect(platformApi).toContain(
      ".merge(crate::data_observability::bi::routes::routes())",
    );
    expect(biRoutes).toContain(
      `.route("${DATA_OBSERVABILITY_API_ROUTES.biRefreshAlert("{id}")}",`,
    );

    // Saving a BI tool - Add or Edit - keeps its monitor as saved.
    expect(
      readPackagesSquashed(
        "App/FeatureSet/Dashboard/src/Pages/DataObservability/BiDashboards.tsx",
      ),
    ).toContain(
      "await keepRefreshAlert(connection); await readTool(connection);",
    );
  });

  test("dbt artifacts - migration, ingest route and Rust CLI command - are wired", () => {
    expect(migrations).toContain("AddDbtArtifacts1808991700000");
    expect(migrations.indexOf("AddDbtArtifacts1808991700000")).toBeGreaterThan(
      migrations.indexOf("AddDataPipelineSchedule1808991600000"),
    );
    expect(schema).toContain('"dbtNode" jsonb');
    expect(schema).toContain('"externalId" character varying(500)');
    expect(readRepoSquashed(SECONDARY_INGEST_RS)).toContain(
      '"/dbt/v1/artifacts"',
    );
    expect(readRepoSquashed(CLI_COMMANDS_RS)).toContain(
      '"/telemetry/dbt/v1/artifacts"',
    );
  });

  test("data alerts - model, baseline migration, schema and alert view - are wired", () => {
    expect(
      readPackagesSquashed("Common/Models/DatabaseModels/Index.ts"),
    ).toContain("DataAlert,");
    expect(migrations).toContain("AddDataAlerts1808991800000");
    expect(migrations.indexOf("AddDataAlerts1808991800000")).toBeGreaterThan(
      migrations.indexOf("AddDbtArtifacts1808991700000"),
    );
    expect(schema).toContain('CREATE TABLE public."DataAlert"');
    expect(platformApi).toContain(
      ".merge(crate::data_observability::lineage::routes::routes())",
    );
    expect(dataObservabilityRoutes).toContain(
      '"/data-observability/alerts/{id}/explanation"',
    );
    expect(dataObservabilityRoutes).toContain(
      '"/data-observability/alerts/{id}/feedback"',
    );
    expect(readRoutesSquashed(DATA_OBSERVABILITY_LINEAGE_ROUTES_RS)).toContain(
      '"/data-observability/alerts/{id}/lineage"',
    );
    expect(
      readPackagesSquashed(
        "App/FeatureSet/Dashboard/src/Pages/Alerts/View/Index.tsx",
      ),
    ).toContain("<DataAlertLineage alertId={modelId} />");
  });

  test("a table's reads - its baseline migration and columns - are wired", () => {
    expect(migrations).toContain("AddDataAssetReads1808991900000");
    expect(
      migrations.indexOf("AddDataAssetReads1808991900000"),
    ).toBeGreaterThan(migrations.indexOf("AddDataAlerts1808991800000"));
    expect(schema).toContain('"lastReadAt" timestamp with time zone');
    expect(schema).toContain('"unreadSince" timestamp with time zone');
  });

  test("data products - model, baseline migration, schema, check job and pages - are wired", () => {
    expect(
      readPackagesSquashed("Common/Models/DatabaseModels/Index.ts"),
    ).toContain("DataProduct,");
    expect(migrations).toContain("AddDataProducts1808992100000");
    expect(migrations.indexOf("AddDataProducts1808992100000")).toBeGreaterThan(
      migrations.indexOf("AddDataAssetLineageSource1808992000000"),
    );
    expect(schema).toContain('CREATE TABLE public."DataProduct"');
    expect(schema).toContain('CREATE TABLE public."DataProductDataAsset"');
    expect(workersCatalog).toContain('"DataObservability:CheckDataProducts"');

    const routes: string = readPackagesSquashed(
      "App/FeatureSet/Dashboard/src/Routes/DataObservabilityRoutes.tsx",
    );

    for (const page of [
      "DataObservabilityDataProductsPage",
      "DataProductViewLayout",
      "DataProductOverviewPage",
      "DataProductSettingsPage",
      "DataProductDeletePage",
    ]) {
      expect(routes).toContain(`<${page}`);
    }
  });

  test("reconciliations - model, baseline migration, schema, sweep job and page - are wired", () => {
    expect(
      readPackagesSquashed("Common/Models/DatabaseModels/Index.ts"),
    ).toContain("DataReconciliation,");
    expect(migrations).toContain("AddDataReconciliations1808992200000");
    expect(
      migrations.indexOf("AddDataReconciliations1808992200000"),
    ).toBeGreaterThan(migrations.indexOf("AddDataProducts1808992100000"));
    expect(schema).toContain('CREATE TABLE public."DataReconciliation"');
    expect(schema).toContain('"dataReconciliationId" uuid');
    expect(workersCatalog).toContain(
      '"DataObservability:CompareReconciliations"',
    );
    for (const route of [
      DATA_OBSERVABILITY_API_ROUTES.reconciliationSync("{id}"),
      DATA_OBSERVABILITY_API_ROUTES.reconciliationRunNow("{id}"),
    ]) {
      expect(dataObservabilityRoutes).toContain(`.route("${route}",`);
    }
    expect(
      readPackagesSquashed(
        "App/FeatureSet/Dashboard/src/Routes/DataObservabilityRoutes.tsx",
      ),
    ).toContain("<DataObservabilityReconciliationsPage");
  });

  test("the Rust probe ingest mounts Data Observability work/result routes", () => {
    const probeIngest: string = readRepoSquashed(PROBE_INGEST_RS);

    expect(probeIngest).toContain('"/probe/data-observability/work"');
    expect(probeIngest).toContain('"/probe/data-observability/result"');
  });

  test("the Rust probe runs its Data Observability collector and declares the pending-work feature", () => {
    const agentless: string = readRepoSquashed(PROBE_AGENTLESS_RS);
    const daemon: string = readRepoSquashed(PROBE_DAEMON_RS);

    expect(agentless).toContain("pub async fn poll_data_observability_once(");
    expect(agentless).toContain("ProbePendingWorkFeature::DataObservability");
    expect(daemon).toContain("poll_data_observability_once");
  });
});
