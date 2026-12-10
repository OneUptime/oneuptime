import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import fs from "fs";
import path from "path";
import React from "react";
import AdminCommandPalette from "../../../../App/FeatureSet/AdminDashboard/src/Components/CommandPalette/AdminCommandPalette";
import {
  ADMIN_PALETTE_NAME_KEYS,
  AdminPageIndexEntry,
  AdminPaletteWords,
  buildAdminPageCommands,
  getAdminPageIndexEntries,
} from "../../../../App/FeatureSet/AdminDashboard/src/Components/CommandPalette/AdminPageSearchIndex";
import * as AdminPageSearchIndex from "../../../../App/FeatureSet/AdminDashboard/src/Components/CommandPalette/AdminPageSearchIndex";
import {
  PaletteCommandMatch,
  PaletteMatchRank,
  filterPaletteCommands,
} from "../../../UI/Components/CommandPalette/PaletteFilter";
import { PaletteCommand } from "../../../UI/Components/CommandPalette/Types";
import Navigation from "../../../UI/Utils/Navigation";
import { ADMIN_DASHBOARD_LANGUAGES } from "../../Helpers/TranslatedLanguages";

/*
 * THE ADMIN DASHBOARD'S SEARCH, IN THE READER'S LANGUAGE (#13121).
 *
 * The palette (Cmd+K) listed its 46 pages, their groups and the Theme
 * actions in English in every language, while the menus beside it named
 * the same pages in the reader's words. It names each now as the menu that
 * links to it does - the top menu and the Health side menu by their
 * English, looked up as written, the Settings side menu by its own keys -
 * and still finds each by its English.
 */

type Locale = { [key: string]: string | Locale };

const ADMIN_SOURCE: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "App",
  "FeatureSet",
  "AdminDashboard",
  "src",
);

const readLocale: (language: string) => Locale = (language: string): Locale => {
  return JSON.parse(
    fs.readFileSync(
      path.join(ADMIN_SOURCE, "Locales", `${language}.json`),
      "utf8",
    ),
  ) as Locale;
};

// A nested entry ("sideMenu.settingsSso"), or undefined.
const nestedIn: (locale: Locale, key: string) => string | undefined = (
  locale: Locale,
  key: string,
): string | undefined => {
  let node: string | Locale | undefined = locale;

  for (const part of key.split(".")) {
    node = typeof node === "object" ? node[part] : undefined;
  }

  return typeof node === "string" ? node : undefined;
};

// The palette's words in `language`, read straight from its file.
const wordsIn: (language: string) => AdminPaletteWords = (
  language: string,
): AdminPaletteWords => {
  const locale: Locale = readLocale(language);

  return {
    text: (english: string): string => {
      const word: string | Locale | undefined = locale[english];

      return typeof word === "string" ? word : english;
    },
    key: (key: string, english: string): string => {
      return nestedIn(locale, key) || english;
    },
  };
};

const commandsIn: (language: string) => Array<PaletteCommand> = (
  language: string,
): Array<PaletteCommand> => {
  return buildAdminPageCommands({
    navigate: (): void => {},
    words: wordsIn(language),
  });
};

const commandById: (
  commands: Array<PaletteCommand>,
  id: string,
) => PaletteCommand = (
  commands: Array<PaletteCommand>,
  id: string,
): PaletteCommand => {
  const command: PaletteCommand | undefined = commands.find(
    (candidate: PaletteCommand): boolean => {
      return candidate.id === id;
    },
  );

  if (!command) {
    throw new Error(`no command ${id}`);
  }

  return command;
};

// A menu's name for a page: a key it reads, or English it looks up as written.
interface MenuName {
  key?: string | undefined;
  text?: string | undefined;
}

// One item of a menu: the page it links to, its name, and its section's key.
interface MenuItem {
  page: string;
  name: MenuName;
  sectionKey?: string | undefined;
}

/*
 * The name each item of a menu gives the page it links to, read from the
 * menu's source: an item's `title: t("sideMenu.settingsSso")` or `title:
 * "Users"`, then the first `RouteMap[PageMap.X]` after it, before another
 * title. With the key of the side menu section each item is in, where the
 * section names itself by one (<SideMenuSection title={t("sideMenu.basic")}).
 */
const readMenu: (file: string) => Array<MenuItem> = (
  file: string,
): Array<MenuItem> => {
  const source: string = fs.readFileSync(path.join(ADMIN_SOURCE, file), "utf8");
  const tokens: RegExp =
    /<SideMenuSection\s+title=(?:\{t\("([^"]+)"\)\}|"[^"]*")|\btitle: (?:t\("([^"]+)"\)|"([^"]+)")|RouteMap\[PageMap\.([A-Z_]+)\]/g;
  const items: Array<MenuItem> = [];
  let sectionKey: string | undefined = undefined;
  let pending: MenuName | undefined = undefined;

  for (const match of source.matchAll(tokens)) {
    if (match[0].startsWith("<SideMenuSection")) {
      sectionKey = match[1];
      pending = undefined;
    } else if (match[4]) {
      if (pending) {
        items.push({ page: match[4], name: pending, sectionKey: sectionKey });
      }

      pending = undefined;
    } else {
      pending = { key: match[2], text: match[3] };
    }
  }

  return items;
};

const MENUS: Array<MenuItem> = [
  ...readMenu("Components/NavBar/NavBar.tsx"),
  ...readMenu("Pages/Settings/SideMenu.tsx"),
  ...readMenu("Pages/Health/SideMenu.tsx"),
];

const ENTRIES: Array<AdminPageIndexEntry> = getAdminPageIndexEntries();

const KEYS: Array<{ key: string; english: string }> = [
  ...ENTRIES.filter((entry: AdminPageIndexEntry): boolean => {
    return Boolean(entry.titleKey);
  }).map((entry: AdminPageIndexEntry): { key: string; english: string } => {
    return { key: entry.titleKey as string, english: entry.title };
  }),
  ...Array.from(ADMIN_PALETTE_NAME_KEYS.entries()).map(
    ([english, key]: [string, string]): { key: string; english: string } => {
      return { key, english };
    },
  ),
];

describe("the Admin Dashboard's search names its pages as the menus do", () => {
  test("the menus are read: the top menu, Settings and Health", () => {
    const pages: Array<string> = MENUS.map((item: { page: string }): string => {
      return item.page;
    });

    expect(pages).toEqual(
      expect.arrayContaining([
        "USERS",
        "TELEMETRY_USAGE",
        "SETTINGS_SSO",
        "SETTINGS_SELF_MONITORING",
        "HEALTH",
        "HEALTH_SUPPORT_BUNDLE",
      ]),
    );
    expect(
      MENUS.find((item: { page: string }): boolean => {
        return item.page === "SETTINGS_CALL_AND_SMS";
      }),
    ).toEqual({
      page: "SETTINGS_CALL_AND_SMS",
      name: { key: "sideMenu.settingsCallSms", text: undefined },
      sectionKey: "sideMenu.settingsNotifications",
    });
  });

  test("every page a menu links to is named by that menu's key or English", () => {
    const misnamed: Array<string> = [];
    let named: number = 0;

    for (const entry of ENTRIES) {
      const names: Array<MenuName> = MENUS.filter(
        (item: { page: string }): boolean => {
          return item.page === entry.page;
        },
      ).map((item: { name: MenuName }): MenuName => {
        return item.name;
      });

      if (names.length === 0) {
        continue;
      }

      named++;

      const matches: boolean = names.some((name: MenuName): boolean => {
        return name.key
          ? entry.titleKey === name.key
          : !entry.titleKey && entry.title === name.text;
      });

      if (!matches) {
        misnamed.push(`${entry.id}: ${JSON.stringify(names)}`);
      }
    }

    // The top menu's pages, Health's and Settings', but Home.
    expect(named).toBeGreaterThan(40);
    expect(misnamed).toEqual([]);
  });

  test("a Settings page is placed under its side menu section's name", () => {
    const misplaced: Array<string> = [];

    for (const item of MENUS) {
      if (!item.sectionKey) {
        continue;
      }

      const entry: AdminPageIndexEntry | undefined = ENTRIES.find(
        (candidate: AdminPageIndexEntry): boolean => {
          return candidate.page === item.page;
        },
      );
      const section: string | undefined = entry?.breadcrumb?.[1];

      if (
        entry &&
        (!section || ADMIN_PALETTE_NAME_KEYS.get(section) !== item.sectionKey)
      ) {
        misplaced.push(`${entry.id}: ${section} is not ${item.sectionKey}`);
      }
    }

    expect(misplaced).toEqual([]);
  });

  test.each(["en", ...ADMIN_DASHBOARD_LANGUAGES])(
    "every key it names by is in %s, English's as the name's English",
    (language: string) => {
      const locale: Locale = readLocale(language);
      const missing: Array<string> = KEYS.filter(
        (name: { key: string; english: string }): boolean => {
          const word: string | undefined = nestedIn(locale, name.key);

          return !word || (language === "en" && word !== name.english);
        },
      ).map((name: { key: string }): string => {
        return name.key;
      });

      expect(KEYS.length).toBeGreaterThan(20);
      expect(missing).toEqual([]);
    },
  );

  /*
   * OneUptime Health's menu, regrouped (#13562): searching the name the
   * menu gives a page, in the reader's language, finds that page by its
   * whole name, folded section or not.
   */
  test.each(["en", ...ADMIN_DASHBOARD_LANGUAGES])(
    "%s: finds every page of the Health menu by the menu's name for it",
    (language: string) => {
      const commands: Array<PaletteCommand> = commandsIn(language);
      const words: AdminPaletteWords = wordsIn(language);
      const health: Array<MenuItem> = readMenu("Pages/Health/SideMenu.tsx");

      expect(health).toHaveLength(19);

      const unfound: Array<string> = health
        .filter((item: MenuItem): boolean => {
          const entry: AdminPageIndexEntry | undefined = ENTRIES.find(
            (candidate: AdminPageIndexEntry): boolean => {
              return candidate.page === item.page;
            },
          );

          return (
            !entry ||
            !filterPaletteCommands(
              commands,
              words.text(item.name.text || ""),
            ).some((match: PaletteCommandMatch): boolean => {
              return (
                match.command.id === entry.id &&
                match.rank === PaletteMatchRank.TitleExact
              );
            })
          );
        })
        .map((item: MenuItem): string => {
          return `${item.page}: ${item.name.text}`;
        });

      expect(unfound).toEqual([]);
    },
  );

  test("finds the Health landing page by its old name, Instance Overview (#13562)", () => {
    expect(
      filterPaletteCommands(commandsIn("en"), "instance overview")[0]?.command
        .id,
    ).toBe("admin-health-overview");
  });
});

describe("the Admin Dashboard's search, in the reader's language", () => {
  test("in English, every name reads as written, with no other words", () => {
    for (const command of commandsIn("en")) {
      expect(command.titleAliases).toBeUndefined();
      expect(command.breadcrumbKeywords || []).toEqual([]);
    }
  });

  test("in German, each page, group and place reads as the menus name it", () => {
    const commands: Array<PaletteCommand> = commandsIn("de");
    const callAndSms: PaletteCommand = commandById(
      commands,
      "admin-settings-call-and-sms",
    );

    // The Settings side menu's name, not "Anruf und SMS".
    expect(callAndSms.title).toBe("Anrufe und SMS");
    expect(callAndSms.category).toBe("Einstellungen");
    expect(callAndSms.breadcrumb).toEqual([
      "Einstellungen",
      "Benachrichtigungen",
    ]);
    // Still found by its English.
    expect(callAndSms.titleAliases).toEqual(["Call and SMS"]);
    expect(callAndSms.breadcrumbKeywords).toEqual([
      "Settings",
      "Notifications",
    ]);

    expect(commandById(commands, "admin-settings-sso").breadcrumb).toEqual([
      "Einstellungen",
      "Grundlagen",
    ]);
    expect(
      commandById(commands, "admin-settings-llm-providers").breadcrumb,
    ).toEqual(["Einstellungen", "Für alle Projekte"]);

    const users: PaletteCommand = commandById(commands, "admin-page-users");

    expect(users.title).toBe("Benutzer");
    expect(users.category).toBe("Admin-Dashboard");
    // Without a breadcrumb, a page is searched by its group: its English too.
    expect(users.keywords).toEqual(
      expect.arrayContaining(["accounts", "Admin Dashboard"]),
    );

    const queues: PaletteCommand = commandById(commands, "admin-health-queues");

    expect(queues.category).toBe("Zustand");
    expect(queues.breadcrumb).toEqual(["OneUptime-Zustand"]);
  });

  test.each([...ADMIN_DASHBOARD_LANGUAGES])(
    "in %s, no page, group or place is left in English where the menus word it",
    (language: string) => {
      const english: Array<PaletteCommand> = commandsIn("en");
      const commands: Array<PaletteCommand> = commandsIn(language);
      const locale: Locale = readLocale(language);
      const englishLeft: Array<string> = [];

      commands.forEach((command: PaletteCommand, index: number): void => {
        const inEnglish: PaletteCommand = english[index] as PaletteCommand;
        const pairs: Array<[string, string]> = [
          [command.title, inEnglish.title],
          [command.category, inEnglish.category],
          ...(command.breadcrumb || []).map(
            (crumb: string, crumbIndex: number): [string, string] => {
              return [crumb, inEnglish.breadcrumb![crumbIndex] as string];
            },
          ),
        ];

        for (const [shown, name] of pairs) {
          // A name the language writes as English does: a brand, "Feedback".
          const writtenAsEnglish: boolean =
            locale[name] === name ||
            Array.from(ADMIN_PALETTE_NAME_KEYS.entries()).some(
              ([nameEnglish, key]: [string, string]): boolean => {
                return nameEnglish === name && nestedIn(locale, key) === name;
              },
            ) ||
            ENTRIES.some((entry: AdminPageIndexEntry): boolean => {
              return (
                entry.title === name &&
                Boolean(entry.titleKey) &&
                nestedIn(locale, entry.titleKey as string) === name
              );
            });

          if (shown === name && !writtenAsEnglish) {
            englishLeft.push(`${command.id}: ${name}`);
          }
        }
      });

      expect(englishLeft).toEqual([]);
    },
  );
});

describe("the Admin Dashboard's palette, drawn in German", () => {
  // An instance as the Admin's Utils/i18n.ts has it.
  const instanceIn: (language: string) => Promise<i18n> = async (
    language: string,
  ): Promise<i18n> => {
    const instance: i18n = createInstance();

    await instance.init({
      lng: language,
      fallbackLng: "en",
      resources: {
        en: { translation: readLocale("en") },
        [language]: { translation: readLocale(language) },
      },
      interpolation: { escapeValue: false },
    });

    return instance;
  };

  beforeEach(() => {
    localStorage.clear();
    jest.spyOn(Navigation, "navigate").mockImplementation(() => {});
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("lists its pages, groups and actions in German, and finds them by their English", async () => {
    render(
      <I18nextProvider i18n={await instanceIn("de")}>
        <AdminCommandPalette />
      </I18nextProvider>,
    );

    fireEvent.keyDown(document, { key: "k", metaKey: true });

    const dialog: HTMLElement = screen.getByRole("dialog");

    for (const [id, title] of [
      ["admin-page-users", "Benutzer"],
      ["admin-settings-call-and-sms", "Anrufe und SMS"],
      ["admin-health-queues", "Hintergrund-Warteschlangen"],
      ["admin-action-theme-light", "Zu hellem Design wechseln"],
      ["admin-action-exit", "Admin verlassen"],
    ] as Array<[string, string]>) {
      expect(
        document.getElementById(`command-palette-option-${id}`),
      ).toHaveTextContent(title);
    }

    expect(dialog).toHaveTextContent("Admin-Dashboard");
    expect(dialog).toHaveTextContent("Aktionen");
    expect(dialog).not.toHaveTextContent("Switch to Light Theme");
    expect(dialog).not.toHaveTextContent("Shared with All Projects");

    fireEvent.change(screen.getByRole("combobox"), {
      target: { value: "call and sms" },
    });

    await waitFor(() => {
      expect(
        document.getElementById(
          "command-palette-option-admin-settings-call-and-sms",
        ),
      ).toHaveTextContent("Anrufe und SMS");
    });

    fireEvent.change(screen.getByRole("combobox"), {
      target: { value: "switch to dark theme" },
    });

    await waitFor(() => {
      expect(
        document.getElementById(
          "command-palette-option-admin-action-theme-dark",
        ),
      ).toHaveTextContent("Zu dunklem Design wechseln");
    });
  });

  test("builds its list once however often it is drawn, and again when the reader's language changes", async () => {
    const build: ReturnType<typeof jest.spyOn> = jest.spyOn(
      AdminPageSearchIndex,
      "buildAdminPageCommands",
    );
    const instance: i18n = await instanceIn("de");
    await instance.changeLanguage("en");

    render(
      <I18nextProvider i18n={instance}>
        <AdminCommandPalette />
      </I18nextProvider>,
    );

    // Opened, closed and opened again: drawn four times, built once.
    fireEvent.keyDown(document, { key: "k", metaKey: true });
    fireEvent.keyDown(document, { key: "k", metaKey: true });
    fireEvent.keyDown(document, { key: "k", metaKey: true });

    expect(
      document.getElementById("command-palette-option-admin-page-users"),
    ).toHaveTextContent("Users");
    expect(build).toHaveBeenCalledTimes(1);

    await act(async (): Promise<void> => {
      await instance.changeLanguage("de");
    });

    expect(
      document.getElementById("command-palette-option-admin-page-users"),
    ).toHaveTextContent("Benutzer");
    expect(build).toHaveBeenCalledTimes(2);
  });
});
