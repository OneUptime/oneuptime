import { describe, expect, test } from "@jest/globals";
import path from "path";
import { describeMongoWireVersionError } from "Common/Server/Utils/DataObservability/TableHealthCollector";
import { POSTGRES_RELATION_FILTER } from "Common/Utils/DataObservability/DatabaseAgent/DatabaseAgentStatements";
import { isEnglishCopy } from "../../../FeatureSet/Docs/Utils/Translations";
import {
  DOCS_LANGUAGES,
  readPage,
  TRANSLATED_LANGUAGES,
} from "./DocsContentSupport";
import { strayMarkers } from "./DocsTranslationChecks";
import { PACKAGES_DIR, readRepoFile } from "./InventoryAndApiDocsSupport";

/*
 * THE SERVER VERSIONS CONNECT A DATABASE NAMES (#13601).
 *
 * Data Observability reads MongoDB with the MongoDB Node.js driver in
 * packages/Common (7.10.0 since #13597, MIN_SUPPORTED_SERVER_VERSION = 4.4),
 * Oracle Database over node-oracledb Thin mode (Oracle Database 12.1+),
 * PostgreSQL with pg_class.relispartition (PostgreSQL 10+), and MySQL /
 * MariaDB with MAX_EXECUTION_TIME / max_statement_time (MySQL 5.7+ /
 * MariaDB 10.1+).
 *
 * These hold the MongoDB, Oracle, PostgreSQL and MySQL/MariaDB tabs of
 * data-observability/connect.md - in English and in every translation, on
 * the same lines - to the drivers and statements the collector actually runs.
 */

const PAGE: string = "data-observability/connect";

/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
const mongoWireConstants: {
  MIN_SUPPORTED_SERVER_VERSION: string;
  MAX_SUPPORTED_SERVER_VERSION: string;
  MIN_SUPPORTED_WIRE_VERSION: number;
  MAX_SUPPORTED_WIRE_VERSION: number;
} = require(
  path.join(
    PACKAGES_DIR,
    "Common",
    "node_modules",
    "mongodb",
    "lib",
    "cmap",
    "wire_protocol",
    "constants.js",
  ),
);
/* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */

interface TabSlice {
  label: string;
  startLine: number;
  lines: Array<string>;
}

function readTabs(markdown: string): Array<TabSlice> {
  const lines: Array<string> = markdown.split("\n");
  const tabs: Array<TabSlice> = [];
  let inTabs: boolean = false;
  let current: TabSlice | null = null;

  for (let index: number = 0; index < lines.length; index++) {
    const line: string = lines[index]!;

    if (line === ":::tabs") {
      inTabs = true;
      continue;
    }

    if (inTabs && line === ":::") {
      if (current) {
        tabs.push(current);
        current = null;
      }

      inTabs = false;
      continue;
    }

    if (inTabs && line.startsWith("@tab ")) {
      if (current) {
        tabs.push(current);
      }

      current = {
        label: line.slice("@tab ".length).trim(),
        startLine: index + 1,
        lines: [],
      };
      continue;
    }

    if (current) {
      current.lines.push(line);
    }
  }

  return tabs;
}

function tabByIndex(markdown: string, index: number): TabSlice {
  const tabs: Array<TabSlice> = readTabs(markdown);
  const tab: TabSlice | undefined = tabs[index];

  if (!tab) {
    throw new Error(`Expected tab #${index}, found ${tabs.length} tabs`);
  }

  return tab;
}

const ENGLISH_PAGE: string = readPage("en", PAGE);
const ENGLISH_LINES: Array<string> = ENGLISH_PAGE.split("\n");
const ENGLISH_TABS: Array<TabSlice> = readTabs(ENGLISH_PAGE);

function englishTabIndex(label: string): number {
  const index: number = ENGLISH_TABS.findIndex((tab: TabSlice): boolean => {
    return tab.label === label;
  });

  if (index < 0) {
    throw new Error(`English ${PAGE} has no @tab ${label}`);
  }

  return index;
}

const POSTGRES_TAB_INDEX: number = englishTabIndex("PostgreSQL");
const MYSQL_TAB_INDEX: number = englishTabIndex("MySQL and MariaDB");
const ORACLE_TAB_INDEX: number = englishTabIndex("Oracle");
const MONGODB_TAB_INDEX: number = englishTabIndex("MongoDB");

describe("Data Observability connect.md: supported server versions", () => {
  test("MongoDB tab matches the installed mongodb driver's MIN_SUPPORTED_SERVER_VERSION and collector error", () => {
    const minServer: string = mongoWireConstants.MIN_SUPPORTED_SERVER_VERSION;
    const minWire: number = mongoWireConstants.MIN_SUPPORTED_WIRE_VERSION;
    const mongoTab: string = tabByIndex(
      ENGLISH_PAGE,
      MONGODB_TAB_INDEX,
    ).lines.join("\n");

    expect(mongoTab).toContain(`Requires MongoDB ${minServer} or later.`);
    expect(
      describeMongoWireVersionError(
        `Server at db.internal:27017 reports wire version ${minWire - 1}, but this version of the driver requires at least ${minWire} (MongoDB ${minServer}).`,
      ),
    ).toContain(`OneUptime requires MongoDB ${minServer} or later.`);
  });

  test("Oracle tab matches node-oracledb Thin mode's minimum server version and collector SQL", () => {
    const oracleReadme: string = readRepoFile(
      "Common/node_modules/oracledb/README.md",
    );
    const collector: string = readRepoFile(
      "Common/Server/Utils/DataObservability/TableHealthCollector.ts",
    );
    const oracleTab: string = tabByIndex(
      ENGLISH_PAGE,
      ORACLE_TAB_INDEX,
    ).lines.join("\n");

    expect(oracleReadme).toContain(
      "**Thin mode**: Oracle Database 12.1 (or later) is required.",
    );
    expect(collector).toContain("oracle_maintained = 'N'");
    expect(collector).toContain("FETCH FIRST :1 ROWS ONLY");
    expect(oracleTab).toContain("Requires Oracle Database 12.1 or later.");
  });

  test("PostgreSQL tab matches the catalog filter's minimum server version", () => {
    const postgresTab: string = tabByIndex(
      ENGLISH_PAGE,
      POSTGRES_TAB_INDEX,
    ).lines.join("\n");

    // pg_class.relispartition was introduced in PostgreSQL 10.
    expect(POSTGRES_RELATION_FILTER).toContain("relispartition");
    expect(postgresTab).toContain("Requires PostgreSQL 10 or later.");
  });

  test("MySQL and MariaDB tab matches the session statement timeout statements", () => {
    const collector: string = readRepoFile(
      "Common/Server/Utils/DataObservability/TableHealthCollector.ts",
    );
    const mysqlTab: string = tabByIndex(
      ENGLISH_PAGE,
      MYSQL_TAB_INDEX,
    ).lines.join("\n");

    expect(collector).toContain("SET SESSION MAX_EXECUTION_TIME =");
    expect(collector).toContain("SET SESSION max_statement_time =");
    expect(mysqlTab).toContain(
      "Requires MySQL 5.7 or later, or MariaDB 10.1 or later.",
    );
  });

  describe.each(DOCS_LANGUAGES)("%s", (lang: string) => {
    const page: string = readPage(lang, PAGE);
    const lines: Array<string> = page.split("\n");
    const tabs: Array<TabSlice> = readTabs(page);

    test("keeps exact line-for-line alignment and tab positions with English", () => {
      expect(lines.length).toBe(ENGLISH_LINES.length);
      expect(
        tabs.map((tab: TabSlice): number => {
          return tab.startLine;
        }),
      ).toEqual(
        ENGLISH_TABS.map((tab: TabSlice): number => {
          return tab.startLine;
        }),
      );
    });

    test("names every documented minimum server version on the same tab line as English", () => {
      const minMongo: string = mongoWireConstants.MIN_SUPPORTED_SERVER_VERSION;

      expect(tabByIndex(page, POSTGRES_TAB_INDEX).lines.join("\n")).toContain(
        "PostgreSQL 10",
      );
      expect(tabByIndex(page, MYSQL_TAB_INDEX).lines.join("\n")).toContain(
        "MySQL 5.7",
      );
      expect(tabByIndex(page, MYSQL_TAB_INDEX).lines.join("\n")).toContain(
        "MariaDB 10.1",
      );
      expect(tabByIndex(page, ORACLE_TAB_INDEX).lines.join("\n")).toContain(
        "Oracle Database 12.1",
      );
      expect(tabByIndex(page, MONGODB_TAB_INDEX).lines.join("\n")).toContain(
        `MongoDB ${minMongo}`,
      );
    });

    test("renders with no stray Markdown markers", async () => {
      expect(await strayMarkers(page, lang)).toEqual([]);
    });
  });

  test.each(TRANSLATED_LANGUAGES)(
    "%s remains a real translation, not an English copy",
    (lang: string) => {
      expect(isEnglishCopy(ENGLISH_PAGE, readPage(lang, PAGE))).toBe(false);
    },
  );
});
