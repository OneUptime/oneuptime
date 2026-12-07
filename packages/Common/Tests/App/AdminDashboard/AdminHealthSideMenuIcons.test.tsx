import AdminHealthSideMenu from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/SideMenu";
import AdminSettingsSideMenu from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/SideMenu";
import { EVERY_EDITION_HEALTH_TOOLS } from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Health/CommunityHealthOverview";
import {
  AdminPageIndexEntry,
  getAdminPageIndexEntries,
} from "../../../../App/FeatureSet/AdminDashboard/src/Components/CommandPalette/AdminPageSearchIndex";
import PageMap from "../../../../App/FeatureSet/AdminDashboard/src/Utils/PageMap";
import IconProp from "../../../Types/Icon/IconProp";
import {
  getGlyphOfIcon,
  getGlyphOfSvg,
} from "../../UI/Components/MenuItemIcons";
import {
  DESKTOP_WIDTH,
  goTo,
  renderMenu,
  setViewportWidth,
} from "../Dashboard/SideMenuHarness";
import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { cleanup } from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import fs from "fs";
import path from "path";
import React, { ReactElement } from "react";
import { I18nextProvider } from "react-i18next";

/*
 * Regression tests for issue #13010 ("Improve Icons"):
 * Admin Dashboard > Health used to show chat bubbles for Instance Overview
 * (IconProp.Activity), identical stacked bars for Background Queues and
 * Instance Logs, four identical Database cylinders for PostgreSQL / ClickHouse
 * / Valkey / Migrations, and a plain File icon for Support Bundle.
 *
 * This suite renders the real Admin Health and Settings side menus and checks
 * the rendered SVG glyphs so every item draws a relevant, distinct icon and
 * stays in sync with CommunityHealthOverview and AdminPageSearchIndex.
 */

const ADMIN_ENGLISH: Record<string, unknown> = JSON.parse(
  fs.readFileSync(
    path.join(
      __dirname,
      "..",
      "..",
      "..",
      "..",
      "App",
      "FeatureSet",
      "AdminDashboard",
      "src",
      "Locales",
      "en.json",
    ),
    "utf8",
  ),
) as Record<string, unknown>;

const createAdminI18n: () => i18n = (): i18n => {
  const instance: i18n = createInstance();

  void instance.init({
    lng: "en",
    resources: { en: { translation: ADMIN_ENGLISH } },
    interpolation: { escapeValue: false },
  });

  return instance;
};

const renderAdminMenu: (menu: ReactElement) => Promise<void> = async (
  menu: ReactElement,
): Promise<void> => {
  await renderMenu(
    <I18nextProvider i18n={createAdminI18n()}>{menu}</I18nextProvider>,
  );
};

interface RenderedEntry {
  title: string;
  glyph: string;
}

const getRenderedEntries: () => Array<RenderedEntry> =
  (): Array<RenderedEntry> => {
    return Array.from(document.querySelectorAll<HTMLAnchorElement>("a")).map(
      (anchor: HTMLAnchorElement): RenderedEntry => {
        const title: string = (
          anchor.querySelector('[data-testid="side-menu-item-title"]')
            ?.textContent ??
          anchor.textContent ??
          ""
        ).trim();

        return {
          title,
          glyph: getGlyphOfSvg(anchor.querySelector("svg")),
        };
      },
    );
  };

const glyphOfEntry: (title: string) => string = (title: string): string => {
  const match: RenderedEntry | undefined = getRenderedEntries().find(
    (entry: RenderedEntry): boolean => {
      return entry.title === title;
    },
  );

  if (!match) {
    throw new Error(
      `Expected menu item "${title}", found: ${getRenderedEntries()
        .map((entry: RenderedEntry): string => {
          return entry.title;
        })
        .join(", ")}`,
    );
  }

  return match.glyph;
};

beforeEach(() => {
  setViewportWidth(DESKTOP_WIDTH);
  goTo("/admin/health");
});

afterEach(() => {
  cleanup();
});

describe("Admin Dashboard Health side menu icons (issue #13010)", () => {
  test("every item renders a non-empty, unique SVG glyph with zero duplicates across the menu", async () => {
    await renderAdminMenu(<AdminHealthSideMenu />);

    const entries: Array<RenderedEntry> = getRenderedEntries();

    expect(entries.length).toBeGreaterThanOrEqual(12);

    const seenGlyphs: Map<string, string> = new Map<string, string>();
    const duplicates: Array<string> = [];

    for (const entry of entries) {
      expect(entry.glyph.length).toBeGreaterThan(0);

      const existingTitle: string | undefined = seenGlyphs.get(entry.glyph);

      if (existingTitle) {
        duplicates.push(`"${entry.title}" duplicates "${existingTitle}"`);
      } else {
        seenGlyphs.set(entry.glyph, entry.title);
      }
    }

    expect(duplicates).toEqual([]);
  });

  test("assigns semantic, distinct icons to Overview, Datastores, Diagnostics, and Maintenance", async () => {
    await renderAdminMenu(<AdminHealthSideMenu />);

    // Overview: ECG pulse (not chat bubbles), gauge, distinct queue vs logs
    expect(glyphOfEntry("Instance Overview")).toBe(
      getGlyphOfIcon(IconProp.Activity),
    );
    expect(glyphOfEntry("Instance Overview")).not.toBe(
      getGlyphOfIcon(IconProp.ChatBubbleLeftRight),
    );
    expect(glyphOfEntry("Capacity")).toBe(getGlyphOfIcon(IconProp.Gauge));
    expect(glyphOfEntry("Background Queues")).toBe(
      getGlyphOfIcon(IconProp.InboxStack),
    );
    expect(glyphOfEntry("Instance Logs")).toBe(getGlyphOfIcon(IconProp.Logs));
    expect(glyphOfEntry("Background Queues")).not.toBe(
      glyphOfEntry("Instance Logs"),
    );

    // Datastores: distinct PostgreSQL, ClickHouse, Valkey, and Query Console
    expect(glyphOfEntry("PostgreSQL")).toBe(getGlyphOfIcon(IconProp.Database));
    expect(glyphOfEntry("ClickHouse")).toBe(
      getGlyphOfIcon(IconProp.ChartBarSquare),
    );
    expect(glyphOfEntry("Valkey")).toBe(getGlyphOfIcon(IconProp.Bolt));
    expect(glyphOfEntry("Query Console")).toBe(
      getGlyphOfIcon(IconProp.Terminal),
    );

    // Diagnostics & Maintenance
    expect(glyphOfEntry("Diagnostic Logs")).toBe(
      getGlyphOfIcon(IconProp.DocumentMagnifyingGlass),
    );
    expect(glyphOfEntry("Telemetry")).toBe(getGlyphOfIcon(IconProp.ChartBar));
    expect(glyphOfEntry("Global Probes")).toBe(getGlyphOfIcon(IconProp.Signal));
    expect(glyphOfEntry("Migrations")).toBe(
      getGlyphOfIcon(IconProp.WrenchScrewdriver),
    );
    expect(glyphOfEntry("Support Bundle")).toBe(
      getGlyphOfIcon(IconProp.Archive),
    );
  });

  test("CommunityHealthOverview tool cards match the Health side menu icons", () => {
    const byPage: Map<PageMap, IconProp> = new Map<PageMap, IconProp>(
      EVERY_EDITION_HEALTH_TOOLS.map(
        (tool: { page: PageMap; icon: IconProp }): [PageMap, IconProp] => {
          return [tool.page, tool.icon];
        },
      ),
    );

    expect(byPage.get(PageMap.HEALTH_CAPACITY)).toBe(IconProp.Gauge);
    expect(byPage.get(PageMap.HEALTH_CLICKHOUSE)).toBe(IconProp.ChartBarSquare);
    expect(byPage.get(PageMap.HEALTH_MIGRATIONS)).toBe(
      IconProp.WrenchScrewdriver,
    );
    expect(byPage.get(PageMap.HEALTH_SUPPORT_BUNDLE)).toBe(IconProp.Archive);
  });

  test("AdminPageSearchIndex stays aligned with the Health and Settings side menu icons", () => {
    const byPage: Map<PageMap, IconProp> = new Map<PageMap, IconProp>();
    const entries: Array<AdminPageIndexEntry> = getAdminPageIndexEntries([], {
      isBillingEnabled: true,
    });

    for (const entry of entries) {
      if (entry.page) {
        byPage.set(entry.page, entry.icon);
      }
    }

    expect(byPage.get(PageMap.HEALTH)).toBe(IconProp.Activity);
    expect(byPage.get(PageMap.HEALTH_CAPACITY)).toBe(IconProp.Gauge);
    expect(byPage.get(PageMap.HEALTH_QUEUES)).toBe(IconProp.InboxStack);
    expect(byPage.get(PageMap.HEALTH_CLICKHOUSE)).toBe(IconProp.ChartBarSquare);
    expect(byPage.get(PageMap.HEALTH_REDIS)).toBe(IconProp.Bolt);
    expect(byPage.get(PageMap.HEALTH_LOGS)).toBe(
      IconProp.DocumentMagnifyingGlass,
    );
    expect(byPage.get(PageMap.HEALTH_MIGRATIONS)).toBe(
      IconProp.WrenchScrewdriver,
    );
    expect(byPage.get(PageMap.HEALTH_SUPPORT_BUNDLE)).toBe(IconProp.Archive);
    expect(byPage.get(PageMap.SETTINGS_DATA_RETENTION)).toBe(IconProp.Archive);
    expect(byPage.get(PageMap.SETTINGS_API_KEY)).toBe(IconProp.Key);
    expect(byPage.get(PageMap.ENTERPRISE_LICENSES)).toBe(IconProp.Key);
  });
});

describe("Admin Dashboard Settings side menu icons (issue #13010)", () => {
  test("Server section uses Archive for Data Retention and Key for API Key", async () => {
    goTo("/admin/settings/data-retention");
    await renderAdminMenu(<AdminSettingsSideMenu />);

    expect(glyphOfEntry("Data Retention")).toBe(
      getGlyphOfIcon(IconProp.Archive),
    );
    expect(glyphOfEntry("API Key")).toBe(getGlyphOfIcon(IconProp.Key));
    expect(glyphOfEntry("Data Retention")).not.toBe(
      getGlyphOfIcon(IconProp.Database),
    );
  });
});
