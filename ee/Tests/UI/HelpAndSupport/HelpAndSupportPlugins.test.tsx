import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import fs from "fs";
import path from "path";
import React from "react";

/*
 * Help and Support in the Enterprise Admin Dashboard plugin, as the Enterprise
 * image builds it ("@oneuptime/ee-admin-dashboard" is the REAL ee plugin here):
 *
 *   - Settings > Help and Support is a page at /admin/settings/help-and-support,
 *     downloaded only when it is opened, and an entry in the Settings side menu
 *     under Basic (after License) on every Enterprise installation;
 *   - Admin Dashboard Cmd+K indexes it on Enterprise Edition and never on
 *     Community Edition;
 *   - the Community build has none of it: its plugin stub is empty, and core
 *     never routes or mounts the page;
 *   - the page's files reach core only through Common/...,
 *     "@oneuptime/admin-dashboard/...", and the Enterprise UI's own license
 *     helpers.
 */

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string): string => {
          return key;
        },
      };
    },
  };
});

import AdminEnterprisePlugins from "../../../AdminDashboard/Index";
import { EnterpriseSettingsSideMenuItems } from "../../../AdminDashboard/EnterpriseSettings";
import HelpAndSupportPlugins from "../../../AdminDashboard/HelpAndSupport/Plugins";
import HelpAndSupportSideMenuItem from "../../../AdminDashboard/HelpAndSupport/HelpAndSupportSideMenuItem";
import {
  HELP_AND_SUPPORT_SETTINGS_PAGE_PATH,
  HELP_AND_SUPPORT_SETTINGS_PAGE_TITLE,
} from "../../../AdminDashboard/HelpAndSupport/HelpAndSupportPaths";
import {
  AdminPaletteWords,
  buildAdminPageCommands,
} from "@oneuptime/admin-dashboard/Components/CommandPalette/AdminPageSearchIndex";
import AdminCommunityPlugins from "@oneuptime/admin-dashboard/Enterprise/CommunityPlugins";
import {
  EnterpriseSettingsPage,
  getEnterpriseSettingsPageRoute,
} from "@oneuptime/admin-dashboard/Enterprise/EnterprisePlugins";
import SettingsSideMenu from "@oneuptime/admin-dashboard/Pages/Settings/SideMenu";
import { PaletteCommand } from "Common/UI/Components/CommandPalette/Types";
import Navigation from "Common/UI/Utils/Navigation";

const EE_DIR: string = path.resolve(__dirname, "..", "..", "..");
const HELP_AND_SUPPORT_DIR: string = path.join(
  EE_DIR,
  "AdminDashboard",
  "HelpAndSupport",
);
const ADMIN_DASHBOARD_SRC: string = path.join(
  EE_DIR,
  "..",
  "packages",
  "App",
  "FeatureSet",
  "AdminDashboard",
  "src",
);

const TYPESCRIPT_FILE: RegExp = /\.tsx?$/;

// Every name in English, as written: the palette is handed the reader's words (#13121).
const AS_WRITTEN: AdminPaletteWords = {
  text: (english: string): string => {
    return english;
  },
  key: (_key: string, english: string): string => {
    return english;
  },
};
// Core AdminDashboard must never route, import, or mount the Help and Support settings page.
const MOUNTS_HELP_AND_SUPPORT_PAGE: RegExp =
  /Pages\/Settings\/HelpAndSupport|SETTINGS_HELP_AND_SUPPORT|\/admin\/settings\/help-and-support/;
const BLOCK_COMMENT: RegExp = /\/\*[\s\S]*?\*\//g;
const LINE_COMMENT: RegExp = /(^|[^:])\/\/[^\n]*/g;
const IMPORT_SPECIFIER: RegExp =
  /(?:from\s+|import\s*\(\s*|require\(\s*)["']([^"']+)["']/g;

function importsOf(file: string): Array<string> {
  const source: string = fs
    .readFileSync(file, "utf8")
    .replace(BLOCK_COMMENT, " ")
    .replace(LINE_COMMENT, "$1");
  const specifiers: Array<string> = [];
  const pattern: RegExp = new RegExp(IMPORT_SPECIFIER.source, "g");
  let match: RegExpExecArray | null = pattern.exec(source);

  while (match) {
    specifiers.push(match[1] as string);
    match = pattern.exec(source);
  }

  return specifiers;
}

function sourceFilesOf(directory: string): Array<string> {
  const files: Array<string> = [];

  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    const full: string = path.join(directory, entry.name);

    if (entry.isDirectory()) {
      files.push(...sourceFilesOf(full));
    } else if (TYPESCRIPT_FILE.test(entry.name)) {
      files.push(full);
    }
  }

  return files;
}

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("Settings > Help and Support in the Enterprise Admin Dashboard", () => {
  test("is a page at /admin/settings/help-and-support, downloaded only when it opens", async () => {
    const pages: ReadonlyArray<EnterpriseSettingsPage> =
      HelpAndSupportPlugins.SettingsPages || [];

    expect(pages).toHaveLength(1);
    expect(pages[0]!.path).toBe(HELP_AND_SUPPORT_SETTINGS_PAGE_PATH);
    expect(getEnterpriseSettingsPageRoute(pages[0]!.path).toString()).toBe(
      "/admin/settings/help-and-support",
    );

    const lazy: { _payload: { _result: () => Promise<{ default: unknown }> } } =
      pages[0]!.component as unknown as {
        _payload: { _result: () => Promise<{ default: unknown }> };
      };
    const loaded: { default: unknown } = await lazy._payload._result();

    expect(loaded.default).toBe(
      (
        (await import(
          "../../../AdminDashboard/HelpAndSupport/HelpAndSupportSettingsPage"
        )) as { default: unknown }
      ).default,
    );
  });

  test("is part of the plugin the Enterprise image builds, with its side menu entry in Basic", () => {
    expect(AdminEnterprisePlugins.SettingsPages).toEqual(
      expect.arrayContaining([...(HelpAndSupportPlugins.SettingsPages || [])]),
    );
    expect(HelpAndSupportPlugins.SettingsSideMenuItems).toBe(
      HelpAndSupportSideMenuItem,
    );
  });

  test("its side menu entry links to /admin/settings/help-and-support", () => {
    jest.spyOn(Navigation, "isOnThisPage").mockReturnValue(false);

    render(<HelpAndSupportSideMenuItem />);

    expect(HELP_AND_SUPPORT_SETTINGS_PAGE_TITLE).toBe("Help and Support");
    expect(
      screen.getByText("sideMenu.settingsHelpAndSupport").closest("a"),
    ).toHaveAttribute("href", "/admin/settings/help-and-support");
  });

  test("core's Settings side menu shows Help and Support under Basic on Enterprise Edition", () => {
    jest.spyOn(Navigation, "isOnThisPage").mockReturnValue(false);

    render(<SettingsSideMenu />);

    const entry: HTMLElement = screen.getByText(
      "sideMenu.settingsHelpAndSupport",
    );
    const products: HTMLElement = screen.getAllByText(
      "sideMenu.settingsProducts",
    )[0] as HTMLElement;

    expect(entry.closest("a")).toHaveAttribute(
      "href",
      "/admin/settings/help-and-support",
    );
    expect(
      products.compareDocumentPosition(entry) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  test("the Enterprise basic settings entries draw Help and Support", () => {
    jest.spyOn(Navigation, "isOnThisPage").mockReturnValue(false);

    render(<EnterpriseSettingsSideMenuItems />);

    expect(
      screen.getByText("sideMenu.settingsHelpAndSupport"),
    ).toBeInTheDocument();
  });

  test("Cmd+K indexes Help and Support on Enterprise Edition, and omits it on Community Edition", () => {
    const enterpriseCommands: Array<PaletteCommand> = buildAdminPageCommands({
      navigate: jest.fn(),
      words: AS_WRITTEN,
      enterpriseSettingsPages: AdminEnterprisePlugins.SettingsPages,
    });

    const helpCommand: PaletteCommand | undefined = enterpriseCommands.find(
      (command: PaletteCommand) => {
        return command.id === "admin-ee-settings-help-and-support";
      },
    );
    expect(helpCommand).toBeDefined();
    expect(helpCommand?.title).toBe("Help and Support");
    expect(helpCommand?.breadcrumb).toEqual(["Settings", "Basic"]);

    const communityCommands: Array<PaletteCommand> = buildAdminPageCommands({
      navigate: jest.fn(),
      words: AS_WRITTEN,
      enterpriseSettingsPages: AdminCommunityPlugins.SettingsPages,
    });

    expect(
      communityCommands.some((command: PaletteCommand) => {
        return command.title === "Help and Support";
      }),
    ).toBe(false);
  });
});

describe("the Community build", () => {
  test("has no Help and Support settings page: its plugin stub is empty", () => {
    expect(AdminCommunityPlugins).toEqual({});
    expect(AdminCommunityPlugins.SettingsPages).toBeUndefined();
  });

  test("core AdminDashboard never routes or imports the Help and Support settings page", () => {
    for (const file of sourceFilesOf(ADMIN_DASHBOARD_SRC)) {
      const source: string = fs.readFileSync(file, "utf8");

      expect({
        file: path.relative(ADMIN_DASHBOARD_SRC, file),
        mountsHelpAndSupportPage: MOUNTS_HELP_AND_SUPPORT_PAGE.test(source),
      }).toEqual({
        file: path.relative(ADMIN_DASHBOARD_SRC, file),
        mountsHelpAndSupportPage: false,
      });
    }
  });
});

describe("Help and Support plugin imports", () => {
  const ALLOWED_IMPORT: RegExp =
    /^(?:\.|react$|react-i18next$|Common\/|@oneuptime\/admin-dashboard\/)/;

  test("every file under ee/AdminDashboard/HelpAndSupport imports only allowed specifiers", () => {
    const files: Array<string> = sourceFilesOf(HELP_AND_SUPPORT_DIR);

    expect(files.length).toBeGreaterThanOrEqual(7);

    for (const file of files) {
      const unexpected: Array<string> = importsOf(file).filter(
        (specifier: string): boolean => {
          return !ALLOWED_IMPORT.test(specifier);
        },
      );

      expect({
        file: path.relative(EE_DIR, file),
        unexpected,
      }).toEqual({
        file: path.relative(EE_DIR, file),
        unexpected: [],
      });
    }
  });
});
