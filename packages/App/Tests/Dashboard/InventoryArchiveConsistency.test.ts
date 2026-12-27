import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { readRustModuleSource } from "Common/Tests/Helpers/RustSource";
import { INVENTORY_SUMMARY_TILES } from "../../FeatureSet/Dashboard/src/Components/Inventory/InventorySummaryTiles";

/*
 * Adding archiving split the product's rows into two disjoint halves, and
 * introduced a way for its two summaries to disagree that no existing test
 * could see.
 *
 * The Overview's numbers come from one query; the list the tiles drill into
 * runs its own. Those are two queries against one table, written in two
 * places, and nothing tied them together — so the Overview once counted
 * archived rows while the list excluded them. "Total Items: 100" landing on a
 * list of 95, with no error anywhere.
 *
 * The Overview's query runs on the server (inventory_overview.rs), so this
 * reads that source beside the list's, at source level, which is the only
 * place the two are comparable.
 */

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
);

const REPO_ROOT: string = path.join(__dirname, "..", "..", "..", "..");

const RUST_NETWORK_INVENTORY: string = path.join(
  REPO_ROOT,
  "rust",
  "crates",
  "ou-domain-core",
  "src",
  "network_inventory",
);

const RUST_PG_BASELINE_SCHEMA: string = path.join(
  REPO_ROOT,
  "rust",
  "crates",
  "ou-db-pg",
  "baseline",
  "schema.sql",
);

type ReadCodeFunction = (...segments: Array<string>) => string;

type SquashFileFunction = (filePath: string) => string;

const squashFile: SquashFileFunction = (filePath: string): string => {
  return fs
    .readFileSync(filePath, "utf8")
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/(^|[^:])\/\/[^\n]*/g, "$1")
    .replace(/\s+/g, " ");
};

const readCode: ReadCodeFunction = (...segments: Array<string>): string => {
  return squashFile(path.join(DASHBOARD_SRC, ...segments));
};

describe("the Overview and the list count the same rows", () => {
  const overview: string = readCode("Pages", "Inventory", "Overview.tsx");
  const rustInventory: string = readRustModuleSource(RUST_NETWORK_INVENTORY);
  const rustOverview: string = readRustModuleSource(
    path.join(RUST_NETWORK_INVENTORY, "inventory_overview.rs"),
  );
  const rustSchema: string = fs.readFileSync(RUST_PG_BASELINE_SCHEMA, "utf8");
  const table: string = readCode(
    "Components",
    "Inventory",
    "InventoryTable.tsx",
  );

  test("the Rust server counts the rows of the Overview without the archived ones, by an index", () => {
    expect(rustInventory).toMatch(
      /\.route\(\s*"\/inventory-item\/overview",\s*post\(inventory_overview::overview\)/,
    );
    expect(rustOverview).toContain('json!({ "isArchived": false })');
    expect(rustSchema).toContain(
      'ON public."InventoryItem" USING btree ("projectId", "isArchived")',
    );
  });

  test("the list excludes archived rows too, on its live view", () => {
    expect(table).toContain("isArchived: isArchivedView");
  });

  test("both scope by project", () => {
    // The tenant boundary is not optional on either.
    expect(rustOverview).toContain(
      "auth_project_request(&state, &headers, qp, &body, false).await?",
    );
    expect(table).toContain("ProjectUtil.getCurrentProjectId()!");
  });

  test("the Overview makes one request, so its sections cannot disagree", () => {
    expect((overview.match(/fetchInventoryOverview\(\)/g) || []).length).toBe(
      1,
    );
    expect(overview).not.toContain("ModelAPI");
  });

  test("the archived page is the only surface that asks for archived rows", () => {
    /*
     * If a second page grew its own `isArchived: true` query it would be a
     * second definition of "archived", free to drift from this one.
     */
    const archived: string = readCode("Pages", "Inventory", "Archived.tsx");

    expect(archived).toContain("archivedOnly={true}");
    expect(archived).not.toContain("isArchived:");
  });
});

describe("the tiles leave archiving to the query", () => {
  test("no tile scopes on archived, which the query already handles", () => {
    /*
     * A tile carrying an archived scope would be narrowing rows the query has
     * already removed, and the number would silently be zero.
     */
    for (const tile of INVENTORY_SUMMARY_TILES) {
      expect(Object.keys(tile.scope)).not.toContain("isArchived");
    }
  });
});

describe("the drill-down target respects archiving", () => {
  test("every tile links to the live list, not the archived one", () => {
    /*
     * Tiles count live rows, so they must land on the live list. A tile
     * pointing at the archived route would show none of what it counted.
     */
    const cards: string = readCode(
      "Components",
      "Inventory",
      "InventorySummaryCards.tsx",
    );

    expect(cards).toContain("RouteMap[PageMap.INVENTORY_ITEMS]");
    expect(cards).not.toContain("INVENTORY_ARCHIVED");
  });

  test("the category breakdown links to the live list too", () => {
    const breakdown: string = readCode(
      "Components",
      "Inventory",
      "InventoryBreakdown.tsx",
    );

    expect(breakdown).toContain("RouteMap[PageMap.INVENTORY_ITEMS]");
    expect(breakdown).not.toContain("INVENTORY_ARCHIVED");
  });
});
