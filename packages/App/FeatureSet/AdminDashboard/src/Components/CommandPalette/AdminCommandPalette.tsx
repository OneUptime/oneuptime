import { getAdminDashboardPlugins } from "../../Enterprise/Plugins";
import { EnterpriseSettingsPage } from "../../Enterprise/EnterprisePlugins";
import AdminModelAPI from "../../Utils/ModelAPI";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import { buildAdminPageCommands } from "./AdminPageSearchIndex";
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
 * The Community Edition's settings pages: none. One array, so the commands'
 * memo below is not built again at each render, as a new [] would make it.
 */
const NO_SETTINGS_PAGES: ReadonlyArray<EnterpriseSettingsPage> = [];

const AdminCommandPalette: FunctionComponent = (): ReactElement => {
  const { t } = useTranslation();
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
    getAdminDashboardPlugins().SettingsPages || NO_SETTINGS_PAGES;

  const commands: Array<PaletteCommand> = useMemo((): Array<PaletteCommand> => {
    const pageCommands: Array<PaletteCommand> = buildAdminPageCommands({
      navigate: (route: Route): void => {
        Navigation.navigate(route);
      },
      enterpriseSettingsPages: enterpriseSettingsPages,
    });

    const actionCommands: Array<PaletteCommand> = [
      {
        id: "admin-action-exit",
        title: t("header.exitAdmin", "Exit Admin"),
        category: "Actions",
        icon: IconProp.ArrowCircleRight,
        iconColor: "slate",
        keywords: ["dashboard", "leave admin", "back to dashboard", "exit"],
        onSelect: (): void => {
          Navigation.navigate(DASHBOARD_URL);
        },
      },
      {
        id: "admin-action-theme-light",
        title: "Switch to Light Theme",
        category: "Actions",
        icon: IconProp.Sun,
        iconColor: "amber",
        keywords: ["appearance", "theme", "light mode"],
        onSelect: (): void => {
          ThemeUtil.setPreference(ThemePreference.Light);
        },
      },
      {
        id: "admin-action-theme-dark",
        title: "Switch to Dark Theme",
        category: "Actions",
        icon: IconProp.Moon,
        iconColor: "indigo",
        keywords: ["appearance", "theme", "dark mode"],
        onSelect: (): void => {
          ThemeUtil.setPreference(ThemePreference.Dark);
        },
      },
      {
        id: "admin-action-sign-out",
        title: t("userProfile.signOut", "Sign Out"),
        category: "Actions",
        icon: IconProp.Logout,
        iconColor: "slate",
        keywords: ["logout", "sign out"],
        onSelect: (): void => {
          Navigation.navigate(RouteMap[PageMap.LOGOUT] as Route);
        },
      },
    ];

    return [...pageCommands, ...actionCommands];
  }, [enterpriseSettingsPages, t]);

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
