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
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React from "react";
import AdminCommandPalette, {
  ADMIN_COMMAND_PALETTE_TOGGLE_EVENT,
} from "../../../../App/FeatureSet/AdminDashboard/src/Components/CommandPalette/AdminCommandPalette";
import {
  AdminPaletteWords,
  buildAdminPageCommands,
} from "../../../../App/FeatureSet/AdminDashboard/src/Components/CommandPalette/AdminPageSearchIndex";
import * as AdminPageSearchIndex from "../../../../App/FeatureSet/AdminDashboard/src/Components/CommandPalette/AdminPageSearchIndex";
import AdminHeaderSearch from "../../../../App/FeatureSet/AdminDashboard/src/Components/Header/Search";
import AdminModelAPI from "../../../../App/FeatureSet/AdminDashboard/src/Utils/ModelAPI";
import Project from "../../../Models/DatabaseModels/Project";
import User from "../../../Models/DatabaseModels/User";
import Route from "../../../Types/API/Route";
import Email from "../../../Types/Email";
import IconProp from "../../../Types/Icon/IconProp";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import { PaletteCommand } from "../../../UI/Components/CommandPalette/Types";
import GlobalEvents from "../../../UI/Utils/GlobalEvents";
import Navigation from "../../../UI/Utils/Navigation";

const USER_ID: ObjectID = new ObjectID("16000000-0000-4000-8000-000000000001");
const PROJECT_ID: ObjectID = new ObjectID(
  "16000000-0000-4000-8000-000000000002",
);

// Every name in English, as written: the palette is handed the reader's words (#13121).
const AS_WRITTEN: AdminPaletteWords = {
  text: (english: string): string => {
    return english;
  },
  key: (_key: string, english: string): string => {
    return english;
  },
};

describe("Admin Dashboard Cmd+K Command Palette", () => {
  beforeEach(() => {
    jest.restoreAllMocks();
    localStorage.clear();
    jest.spyOn(Navigation, "navigate").mockImplementation(() => {});
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("buildAdminPageCommands indexes core Admin pages, Health pages, Settings pages, and dynamic EE Settings pages", () => {
    const navigate: ReturnType<typeof jest.fn<(route: Route) => void>> =
      jest.fn<(route: Route) => void>();

    const commands: Array<PaletteCommand> = buildAdminPageCommands({
      navigate,
      // Every name in English, as written.
      words: {
        text: (english: string): string => {
          return english;
        },
        key: (_key: string, english: string): string => {
          return english;
        },
      },
      enterpriseSettingsPages: [
        {
          path: "custom-plugin",
          component: (): React.ReactElement => {
            return <div />;
          },
          title: "Custom Plugin",
          section: "Server",
          icon: IconProp.Server,
          keywords: ["custom", "plugin"],
        },
      ],
    });

    const titles: Array<string> = commands.map((c: PaletteCommand) => {
      return c.title;
    });
    expect(titles).toContain("Users");
    expect(titles).toContain("Projects");
    expect(titles).toContain("PostgreSQL");
    expect(titles).toContain("Valkey");
    expect(titles).toContain("Global LLM Providers");
    expect(titles).toContain("Custom Plugin");

    const customCommand: PaletteCommand | undefined = commands.find(
      (c: PaletteCommand) => {
        return c.title === "Custom Plugin";
      },
    );
    expect(customCommand?.breadcrumb).toEqual(["Settings", "Server"]);
    customCommand?.onSelect();
    expect(navigate).toHaveBeenCalledTimes(1);
    expect(navigate.mock.calls[0]![0].toString()).toContain("custom-plugin");

    const sendEmailCommand: PaletteCommand | undefined = commands.find(
      (c: PaletteCommand) => {
        return c.id === "admin-page-send-email";
      },
    );
    expect(sendEmailCommand).toBeDefined();
    sendEmailCommand?.onSelect();
    expect(navigate).toHaveBeenCalledTimes(2);
    expect(navigate.mock.calls[1]![0].toString()).toBe("/admin/more/email");
  });

  test("omits Help and Support on Community Edition, skips unavailable EE pages, and matches NavBar billing visibility", () => {
    const navigate: ReturnType<typeof jest.fn<(route: Route) => void>> =
      jest.fn<(route: Route) => void>();

    const selfHostedCommands: Array<PaletteCommand> = buildAdminPageCommands({
      navigate,
      words: AS_WRITTEN,
      isBillingEnabled: false,
      enterpriseSettingsPages: [
        {
          path: "visible-plugin",
          component: (): React.ReactElement => {
            return <div />;
          },
          title: "Visible Plugin",
          section: "Basic",
          isAvailable: (): boolean => {
            return true;
          },
        },
        {
          path: "hidden-plugin",
          component: (): React.ReactElement => {
            return <div />;
          },
          title: "Hidden Plugin",
          section: "Basic",
          isAvailable: (): boolean => {
            return false;
          },
        },
      ],
    });

    const selfHostedIds: Array<string> = selfHostedCommands.map(
      (c: PaletteCommand) => {
        return c.id;
      },
    );
    expect(selfHostedIds).not.toContain("admin-settings-help-and-support");
    expect(selfHostedIds).toContain("admin-ee-settings-visible-plugin");
    expect(selfHostedIds).not.toContain("admin-ee-settings-hidden-plugin");
    expect(selfHostedIds).toContain("admin-page-server-setup");
    expect(selfHostedIds).not.toContain("admin-page-enterprise-licenses");

    const cloudCommands: Array<PaletteCommand> = buildAdminPageCommands({
      navigate,
      words: AS_WRITTEN,
      isBillingEnabled: true,
      enterpriseSettingsPages: [],
    });

    const cloudIds: Array<string> = cloudCommands.map((c: PaletteCommand) => {
      return c.id;
    });
    expect(cloudIds).toContain("admin-page-enterprise-licenses");
    expect(cloudIds).not.toContain("admin-page-server-setup");
  });

  test("opens on Cmd/Ctrl+K and Header Search button, filters settings, and searches live Users and Projects", async () => {
    const alice: User = new User();
    alice.id = USER_ID;
    alice.name = new Name("Alice Admin");
    alice.email = new Email("alice@example.com");

    const acme: Project = new Project();
    acme.id = PROJECT_ID;
    acme.name = "Acme Production";

    jest
      .spyOn(AdminModelAPI, "getList")
      .mockImplementation(
        async (args: { modelType: unknown }): Promise<never> => {
          if (args.modelType === User) {
            return {
              data: [alice],
              count: 1,
              skip: 0,
              limit: 6,
            } as never;
          }
          return {
            data: [acme],
            count: 1,
            skip: 0,
            limit: 6,
          } as never;
        },
      );

    render(
      <>
        <AdminHeaderSearch />
        <AdminCommandPalette />
      </>,
    );

    // Closed initially
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    // Open with Cmd+K
    fireEvent.keyDown(document, { key: "k", metaKey: true });
    expect(screen.getByRole("dialog")).toBeInTheDocument();

    // Close with toggle event (same as clicking Header Search again)
    GlobalEvents.dispatchEvent(ADMIN_COMMAND_PALETTE_TOGGLE_EVENT);
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    });

    // Open via clicking the Header Search button
    fireEvent.click(screen.getByRole("button"));
    expect(screen.getByRole("dialog")).toBeInTheDocument();

    const searchInput: HTMLElement = screen.getByRole("combobox");
    fireEvent.change(searchInput, { target: { value: "alice" } });

    await waitFor(() => {
      const userOption: HTMLElement | null = document.getElementById(
        `command-palette-option-admin-users-user-${USER_ID.toString()}`,
      );
      const projectOption: HTMLElement | null = document.getElementById(
        `command-palette-option-admin-projects-project-${PROJECT_ID.toString()}`,
      );
      expect(userOption).toBeInTheDocument();
      expect(userOption).toHaveTextContent("Alice Admin");
      expect(projectOption).toBeInTheDocument();
      expect(projectOption).toHaveTextContent("Acme Production");
    });

    // Clicking a live User result navigates to that User's Admin page
    const userOption: HTMLElement | null = document.getElementById(
      `command-palette-option-admin-users-user-${USER_ID.toString()}`,
    );
    fireEvent.click(userOption!);
    expect(Navigation.navigate).toHaveBeenCalled();
    const navigatedRoute: Route = (Navigation.navigate as unknown as jest.Mock)
      .mock.calls[0]![0] as Route;
    expect(navigatedRoute.toString()).toContain(USER_ID.toString());
  });

  /*
   * The Community Edition has no settings pages of its own: a new empty
   * array at each render changed the commands' memo's dependencies, so the
   * whole page index was built again at each render: each time the palette
   * opened or closed, among others.
   */
  test("builds its page commands once on the Community Edition, not again at each render", async () => {
    jest.spyOn(AdminPageSearchIndex, "buildAdminPageCommands");

    render(<AdminCommandPalette />);

    // Each opens or closes it, and renders it again.
    fireEvent.keyDown(document, { key: "k", metaKey: true });
    expect(screen.getByRole("dialog")).toBeInTheDocument();
    fireEvent.keyDown(document, { key: "k", metaKey: true });
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    });
    fireEvent.keyDown(document, { key: "k", metaKey: true });
    expect(screen.getByRole("dialog")).toBeInTheDocument();

    expect(AdminPageSearchIndex.buildAdminPageCommands).toHaveBeenCalledTimes(
      1,
    );
  });
});
