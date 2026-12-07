import { getAdminDashboardPlugins } from "../../Enterprise/Plugins";
import { EnterpriseSettingsPage } from "../../Enterprise/EnterprisePlugins";
import AdminModelAPI from "../../Utils/ModelAPI";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import {
  AdminPaletteWords,
  buildAdminPageCommands,
} from "./AdminPageSearchIndex";
import Project from "Common/Models/DatabaseModels/Project";
import User from "Common/Models/DatabaseModels/User";
import Route from "Common/Types/API/Route";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import Search from "Common/Types/BaseDatabase/Search";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import IconProp from "Common/Types/Icon/IconProp";
import CommandPalette from "Common/UI/Components/CommandPalette/CommandPalette";
import {
  PaletteCommand,
  PaletteSearchProvider,
  PaletteSearchResult,
} from "Common/UI/Components/CommandPalette/Types";
import { DASHBOARD_URL } from "Common/UI/Config";
import GlobalEvents from "Common/UI/Utils/GlobalEvents";
import Navigation from "Common/UI/Utils/Navigation";
import ThemeUtil, { ThemePreference } from "Common/UI/Utils/Theme";
import useTranslateValue from "Common/UI/Utils/Translation";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useState,
} from "react";
import { useTranslation } from "react-i18next";

export const ADMIN_COMMAND_PALETTE_TOGGLE_EVENT: string =
  "ADMIN_COMMAND_PALETTE_TOGGLE";

export const ADMIN_COMMAND_PALETTE_RECENTS_KEY: string =
  "oneuptime-admin-command-palette-recents";

const SEARCH_RESULT_LIMIT: number = 6;

/*
 * The Community Edition adds no Settings pages: one empty list for every
 * render, as a new one each render would build the palette's list again.
 */
const NO_ENTERPRISE_SETTINGS_PAGES: ReadonlyArray<EnterpriseSettingsPage> = [];

const AdminCommandPalette: FunctionComponent = (): ReactElement => {
  const { t } = useTranslation();
  const { translateString, language } = useTranslateValue();
  const [isOpen, setIsOpen] = useState<boolean>(false);

  useEffect(() => {
    const onKeyDown: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k") {
        event.preventDefault();
        setIsOpen((prev: boolean): boolean => {
          return !prev;
        });
      }
    };

    const onToggle: () => void = (): void => {
      setIsOpen((prev: boolean): boolean => {
        return !prev;
      });
    };

    document.addEventListener("keydown", onKeyDown);
    GlobalEvents.addEventListener(ADMIN_COMMAND_PALETTE_TOGGLE_EVENT, onToggle);

    return () => {
      document.removeEventListener("keydown", onKeyDown);
      GlobalEvents.removeEventListener(
        ADMIN_COMMAND_PALETTE_TOGGLE_EVENT,
        onToggle,
      );
    };
  }, []);

  const enterpriseSettingsPages: ReadonlyArray<EnterpriseSettingsPage> =
    getAdminDashboardPlugins().SettingsPages || NO_ENTERPRISE_SETTINGS_PAGES;

  /*
   * Built again only when the reader's language or the Settings pages
   * change, not on every render (#13121): translateString is made anew
   * each render, but reads its words through t and the language, which
   * change only when the language does.
   */
  const commands: Array<PaletteCommand> = useMemo((): Array<PaletteCommand> => {
    /*
     * Every name in the reader's language, as the menus beside the palette
     * name it (#13121): English looked up as written, as they look theirs
     * up, and a menu's own key read.
     */
    const tx: (english: string) => string = (english: string): string => {
      return translateString(english) ?? english;
    };

    const words: AdminPaletteWords = {
      text: tx,
      key: (key: string, english: string): string => {
        return t(key, english);
      },
    };

    // An action's name in the reader's words, still found by its English.
    const actionName: (
      shown: string,
      english: string,
    ) => { title: string; titleAliases: Array<string> | undefined } = (
      shown: string,
      english: string,
    ): { title: string; titleAliases: Array<string> | undefined } => {
      return {
        title: shown,
        titleAliases: shown === english ? undefined : [english],
      };
    };

    const pageCommands: Array<PaletteCommand> = buildAdminPageCommands({
      navigate: (route: Route): void => {
        Navigation.navigate(route);
      },
      enterpriseSettingsPages: enterpriseSettingsPages,
      words: words,
    });

    const actionsCategory: string = tx("Actions");

    const actionCommands: Array<PaletteCommand> = [
      {
        id: "admin-action-exit",
        ...actionName(t("header.exitAdmin", "Exit Admin"), "Exit Admin"),
        category: actionsCategory,
        icon: IconProp.ArrowCircleRight,
        iconColor: "slate",
        keywords: ["dashboard", "leave admin", "back to dashboard", "exit"],
        onSelect: (): void => {
          Navigation.navigate(DASHBOARD_URL);
        },
      },
      {
        id: "admin-action-theme-light",
        ...actionName(tx("Switch to Light Theme"), "Switch to Light Theme"),
        category: actionsCategory,
        icon: IconProp.Sun,
        iconColor: "amber",
        keywords: ["appearance", "theme", "light mode"],
        onSelect: (): void => {
          ThemeUtil.setPreference(ThemePreference.Light);
        },
      },
      {
        id: "admin-action-theme-dark",
        ...actionName(tx("Switch to Dark Theme"), "Switch to Dark Theme"),
        category: actionsCategory,
        icon: IconProp.Moon,
        iconColor: "indigo",
        keywords: ["appearance", "theme", "dark mode"],
        onSelect: (): void => {
          ThemeUtil.setPreference(ThemePreference.Dark);
        },
      },
      {
        id: "admin-action-sign-out",
        ...actionName(t("userProfile.signOut", "Sign Out"), "Sign Out"),
        category: actionsCategory,
        icon: IconProp.Logout,
        iconColor: "slate",
        keywords: ["logout", "sign out"],
        onSelect: (): void => {
          Navigation.navigate(RouteMap[PageMap.LOGOUT] as Route);
        },
      },
    ];

    return [...pageCommands, ...actionCommands];
  }, [enterpriseSettingsPages, t, language]);

  const searchProviders: Array<PaletteSearchProvider> =
    useMemo((): Array<PaletteSearchProvider> => {
      return [
        {
          id: "admin-users",
          title: t("navbar.users", "Users"),
          search: async (
            searchText: string,
          ): Promise<Array<PaletteSearchResult>> => {
            const trimmed: string = searchText.trim();
            if (!trimmed) {
              return [];
            }

            const queryField: "email" | "name" = trimmed.includes("@")
              ? "email"
              : "name";

            const result: ListResult<User> = await AdminModelAPI.getList<User>({
              modelType: User,
              query: {
                [queryField]: new Search(trimmed),
              },
              limit: SEARCH_RESULT_LIMIT,
              skip: 0,
              select: {
                _id: true,
                name: true,
                email: true,
              },
              sort: {
                createdAt: SortOrder.Descending,
              },
              requestOptions: {
                isMultiTenantRequest: true,
              },
            });

            return (result.data || [])
              .filter((user: User): boolean => {
                return Boolean(user.id);
              })
              .map((user: User): PaletteSearchResult => {
                const displayName: string =
                  user.name?.toString() || user.email?.toString() || "User";
                const emailText: string | undefined = user.email?.toString();

                return {
                  id: `user-${user.id!.toString()}`,
                  title: displayName,
                  description:
                    emailText && emailText !== displayName
                      ? emailText
                      : undefined,
                  icon: IconProp.User,
                  iconColor: "blue",
                  onSelect: (): void => {
                    Navigation.navigate(
                      RouteUtil.populateRouteParams(
                        RouteMap[PageMap.USER_VIEW] as Route,
                        { modelId: user.id! },
                      ),
                    );
                  },
                };
              });
          },
        },
        {
          id: "admin-projects",
          title: t("navbar.projects", "Projects"),
          search: async (
            searchText: string,
          ): Promise<Array<PaletteSearchResult>> => {
            const trimmed: string = searchText.trim();
            if (!trimmed) {
              return [];
            }

            const result: ListResult<Project> =
              await AdminModelAPI.getList<Project>({
                modelType: Project,
                query: {
                  name: new Search(trimmed),
                },
                limit: SEARCH_RESULT_LIMIT,
                skip: 0,
                select: {
                  _id: true,
                  name: true,
                },
                sort: {
                  createdAt: SortOrder.Descending,
                },
                requestOptions: {
                  isMultiTenantRequest: true,
                },
              });

            return (result.data || [])
              .filter((project: Project): boolean => {
                return Boolean(project.id);
              })
              .map((project: Project): PaletteSearchResult => {
                return {
                  id: `project-${project.id!.toString()}`,
                  title: project.name?.toString() || "Project",
                  icon: IconProp.Folder,
                  iconColor: "blue",
                  onSelect: (): void => {
                    Navigation.navigate(
                      RouteUtil.populateRouteParams(
                        RouteMap[PageMap.PROJECT_VIEW] as Route,
                        { modelId: project.id! },
                      ),
                    );
                  },
                };
              });
          },
        },
      ];
    }, [t]);

  return (
    <CommandPalette
      commands={commands}
      searchProviders={searchProviders}
      isOpen={isOpen}
      onClose={() => {
        setIsOpen(false);
      }}
      recentStorageKey={ADMIN_COMMAND_PALETTE_RECENTS_KEY}
      browseHint={t(
        "commandPalette.browseHint",
        "Jump to any Admin Dashboard page, setting, user, or project.",
      )}
    />
  );
};

export default AdminCommandPalette;
