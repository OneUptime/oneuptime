import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { readRustModuleSource } from "Common/Tests/Helpers/RustSource";
import ThreatIntelIndicator from "Common/Models/AnalyticsModels/ThreatIntelIndicator";
import AnalyticsTableColumn from "Common/Types/AnalyticsDatabase/TableColumn";
import AnalyticsTableEngine from "Common/Types/AnalyticsDatabase/AnalyticsTableEngine";
import TableColumnType from "Common/Types/AnalyticsDatabase/TableColumnType";

/*
 * The threat-intel vertical is wired through five registries that fail
 * SILENTLY when an entry is missing: an analytics model absent from the
 * AnalyticsServices array is never created at boot, a cron file not
 * imported in Workers/Index.ts never runs, an unregistered Postgres
 * migration never applies, and an unmounted BaseAPI router just 404s.
 * These tests read the registries as text (the ChangeEventRow test
 * discipline) so a refactor that drops an entry fails here instead of in
 * production.
 */

function repoPath(relative: string): string {
  return path.join(__dirname, "../../..", relative);
}

function repoRootPath(relative: string): string {
  return path.join(__dirname, "../../../..", relative);
}

function readSquashed(relative: string): string {
  return fs.readFileSync(repoPath(relative), "utf8").replace(/\s+/g, " ");
}

function readRepoRoot(relative: string): string {
  const fullPath: string = repoRootPath(relative);

  if (
    relative.endsWith(".rs") ||
    (fs.existsSync(fullPath) && fs.statSync(fullPath).isDirectory())
  ) {
    return readRustModuleSource(fullPath);
  }

  return fs.readFileSync(fullPath, "utf8");
}

describe("ThreatIntelIndicator model shape", () => {
  const model: ThreatIntelIndicator = new ThreatIntelIndicator();

  test("is a ReplacingMergeTree with a column literally named version", () => {
    /*
     * ClusterConfig.getStorageEngine renders ReplacingMergeTree(version),
     * so the version column's NAME is part of the storage contract.
     */
    expect(model.tableEngine).toBe(AnalyticsTableEngine.ReplacingMergeTree);

    const versionColumn: AnalyticsTableColumn | undefined =
      model.tableColumns.find((column: AnalyticsTableColumn): boolean => {
        return column.key === "version";
      });

    expect(versionColumn).toBeDefined();
    expect(versionColumn?.type).toBe(TableColumnType.UInt64);
    expect(versionColumn?.required).toBe(true);
  });

  test("identity and expiry: sorted by (project, feed, value, stix id), TTL on retentionDate", () => {
    expect(model.sortKeys).toEqual([
      "projectId",
      "feedId",
      "indicatorValue",
      "stixId",
    ]);
    expect(model.ttlExpression).toBe("retentionDate DELETE");
    expect(model.partitionKey).toContain("retentionDate");
  });

  test("carries every column the matcher and enricher read version-aware", () => {
    const columnKeys: Array<string> = model.tableColumns.map(
      (column: AnalyticsTableColumn): string => {
        return column.key;
      },
    );

    for (const requiredKey of [
      "projectId",
      "feedId",
      "feedName",
      "stixId",
      "indicatorType",
      "indicatorValue",
      "indicatorName",
      "confidence",
      "stixLabels",
      "validFrom",
      "validUntil",
      "revoked",
      "version",
      "retentionDate",
    ]) {
      expect(columnKeys).toContain(requiredKey);
    }
  });
});

describe("registry wiring", () => {
  test("both analytics registries carry ThreatIntelIndicator and Rust registers ThreatIntelIndicatorItemV1", () => {
    expect(readSquashed("Common/Models/AnalyticsModels/Index.ts")).toContain(
      "ThreatIntelIndicator,",
    );
    expect(
      readRepoRoot("rust/crates/ou-db-pg/src/server_products/record_tables.rs"),
    ).toContain('"ThreatIntelIndicatorItemV1"');
  });

  test("the Postgres model and Rust record table are registered for ThreatIntelFeed", () => {
    expect(readSquashed("Common/Models/DatabaseModels/Index.ts")).toContain(
      "ThreatIntelFeed,",
    );
    expect(
      readRepoRoot("rust/crates/ou-db-pg/src/server_products/record_tables.rs"),
    ).toContain('"ThreatIntelFeed"');
  });

  test("the ThreatIntelFeed migration is recorded in Rust PostgreSQL baseline", () => {
    expect(
      readRepoRoot("rust/crates/ou-db-pg/baseline/typeorm_migrations.tsv"),
    ).toContain("MigrationName1787923136162");
    expect(readRepoRoot("rust/crates/ou-db-pg/baseline/schema.sql")).toContain(
      'CREATE TABLE public."ThreatIntelFeed"',
    );
  });

  test("both ThreatIntel cron jobs are registered in Rust workers catalog and domain sweeps", () => {
    const catalog: string = readRepoRoot(
      "rust/crates/ou-workers/src/catalog_data.rs",
    );
    const sweeps: string = readRepoRoot(
      "rust/crates/ou-domain-platform/src/security_detection.rs",
    );
    expect(catalog).toContain('"ThreatIntel:PollThreatIntelFeeds"');
    expect(catalog).toContain('"ThreatIntel:MatchThreatIntelIndicators"');
    expect(sweeps).toContain('"ThreatIntel:PollThreatIntelFeeds"');
    expect(sweeps).toContain('"ThreatIntel:MatchThreatIntelIndicators"');
  });

  test("the docs page exists and is in the docs nav", () => {
    expect(
      fs.existsSync(
        repoPath(
          "App/FeatureSet/Docs/Content/en/telemetry/threat-intelligence.md",
        ),
      ),
    ).toBe(true);
    expect(readSquashed("App/FeatureSet/Docs/Utils/Nav.ts")).toContain(
      "/docs/telemetry/threat-intelligence",
    );
  });

  test("the dashboard route is wired end to end", () => {
    expect(
      readSquashed("App/FeatureSet/Dashboard/src/Utils/PageMap.ts"),
    ).toContain("SECURITY_EVENTS_THREAT_INTEL");
    expect(
      readSquashed("App/FeatureSet/Dashboard/src/Utils/RouteMap.ts"),
    ).toContain('[PageMap.SECURITY_EVENTS_THREAT_INTEL]: "threat-intel"');
    expect(
      readSquashed(
        "App/FeatureSet/Dashboard/src/Routes/SecurityEventsRoutes.tsx",
      ),
    ).toContain("SecurityEventsThreatIntelPage");
    const navigation: string = readSquashed(
      "App/FeatureSet/Dashboard/src/Utils/SecurityEventsNavigation.ts",
    );
    // A page of its own in the Detections section, after the Rule Library.
    expect(navigation).toContain(
      '{ page: PageMap.SECURITY_EVENTS_RULE_LIBRARY, title: "Rule Library", icon: IconProp.SquareStack3D, }, { page: PageMap.SECURITY_EVENTS_THREAT_INTEL, title: "Threat Intel", icon: IconProp.Bug, },',
    );
    expect(navigation).toContain('title: "Detections", startsCollapsed: true,');
    expect(
      readSquashed(
        "App/FeatureSet/Dashboard/src/Pages/SecurityEvents/Layout.tsx",
      ),
    ).toContain("sideMenu={<SecurityEventsSideMenu />}");
  });

  test("Rust HTTP security-events ingest route is mounted", () => {
    const ingest: string = readRepoRoot("rust/crates/ou-ingest/src/secondary");
    expect(ingest).toContain(
      '.route("/security-events/v1/ingest", post(security_events_ingest))',
    );
  });
});
