import "@testing-library/jest-dom";
import {
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { beforeEach, describe, expect, test } from "@jest/globals";
import * as React from "react";
import fs from "fs";
import path from "path";
import { listRustModuleFiles } from "../../Helpers/RustSource";

/*
 * The self-hosted Microsoft Teams failure this suite guards is a content bug,
 * not a logic bug: the product told admins, in prose, that they could skip the
 * one step that makes notifications work ("if someone already installed the
 * OneUptime app ... you can skip the installation steps"), and it hid the
 * install card from projects whose connection was project-level rather than
 * per-user. Both the gating and the words are asserted here.
 */

const MOCK_TEAMS_CLIENT_ID: string = "11111111-2222-3333-4444-555555555555";

const REPO_ROOT: string = path.resolve(__dirname, "../../../..");

const INTEGRATION_COMPONENT_PATH: string = path.join(
  REPO_ROOT,
  "App/FeatureSet/Dashboard/src/Components/MicrosoftTeams/MicrosoftTeamsIntegration.tsx",
);

const DOCS_MARKDOWN_PATH: string = path.join(
  REPO_ROOT,
  "App/FeatureSet/Docs/Content/en/self-hosted/microsoft-teams-integration.md",
);

interface MockConfigState {
  billingEnabled: boolean;
}

/*
 * BILLING_ENABLED separates SaaS from self-hosted and has to differ per test,
 * so it is exposed as a getter over mutable state rather than a frozen value.
 */
const mockConfigState: MockConfigState = {
  billingEnabled: false,
};

interface MockAuthState {
  isProjectConnected: boolean;
  isUserConnected: boolean;
  isAdminConsentGranted: boolean;
}

const mockAuthState: MockAuthState = {
  isProjectConnected: false,
  isUserConnected: false,
  isAdminConsentGranted: false,
};

jest.mock("../../../UI/Config", () => {
  const actualConfig: Record<string, unknown> = jest.requireActual(
    "../../../UI/Config",
  ) as Record<string, unknown>;

  const mockedConfig: Record<string, unknown> = {
    ...actualConfig,
    MicrosoftTeamsAppClientId: "11111111-2222-3333-4444-555555555555",
  };

  /*
   * defineProperty rather than a `get` in the object literal: TypeScript
   * downlevels a spread-plus-getter literal into Object.assign, which reads the
   * getter once and freezes its value — the accessor has to be attached after
   * the spread to stay live.
   */
  Object.defineProperty(mockedConfig, "BILLING_ENABLED", {
    configurable: true,
    enumerable: true,
    get: (): boolean => {
      return mockConfigState.billingEnabled;
    },
  });

  return mockedConfig;
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return {
          toString: () => {
            return "project-id";
          },
        };
      },
      getCurrentProject: () => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      getUserId: () => {
        return {
          toString: () => {
            return "user-id";
          },
        };
      },
      /*
       * Not a master admin, and no permission snapshot: the card that asks
       * everybody to connect is for owners and admins (AskToConnectCard has
       * its own suite), so this page draws without it.
       */
      isMasterAdmin: () => {
        return false;
      },
    },
  };
});

jest.mock("../../../UI/Utils/Navigation", () => {
  return {
    __esModule: true,
    default: {
      getQueryStringByName: () => {
        return null;
      },
      navigate: () => {},
      getLocation: () => {
        return { pathname: "/" };
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getCommonHeaders: () => {
        return {};
      },
      deleteItem: async () => {
        return undefined;
      },
      getList: async (data: { modelType: { name?: string } }) => {
        const modelName: string = data.modelType?.name || "";
        const state: MockAuthState = mockAuthState as MockAuthState;

        if (modelName.includes("Project")) {
          if (!state.isProjectConnected) {
            return { data: [], count: 0, skip: 0, limit: 1 };
          }

          return {
            data: [
              {
                id: {
                  toString: () => {
                    return "project-auth-token-id";
                  },
                },
                miscData: {
                  adminConsentGranted: state.isAdminConsentGranted,
                },
              },
            ],
            count: 1,
            skip: 0,
            limit: 1,
          };
        }

        if (!state.isUserConnected) {
          return { data: [], count: 0, skip: 0, limit: 1 };
        }

        return {
          data: [
            {
              id: {
                toString: () => {
                  return "user-auth-token-id";
                },
              },
              miscData: {},
            },
          ],
          count: 1,
          skip: 0,
          limit: 1,
        };
      },
    },
  };
});

/*
 * The sibling cards each fetch on mount and are irrelevant to the install
 * guidance; stubbing them keeps the render deterministic without weakening any
 * assertion below.
 */
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/MicrosoftTeams/MicrosoftTeamsChannelsCard",
  () => {
    return {
      __esModule: true,
      default: () => {
        return <div data-testid="channels-card" />;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/MicrosoftTeams/MicrosoftTeamsChatsCard",
  () => {
    return {
      __esModule: true,
      default: () => {
        return <div data-testid="chats-card" />;
      },
    };
  },
);

import MicrosoftTeamsIntegration, {
  MICROSOFT_TEAMS_SETUP_GUIDE_DESCRIPTION,
  MICROSOFT_TEAMS_SETUP_GUIDE_TEST_ID,
  MICROSOFT_TEAMS_SETUP_GUIDE_TITLE,
} from "../../../../App/FeatureSet/Dashboard/src/Components/MicrosoftTeams/MicrosoftTeamsIntegration";
import MicrosoftTeamsIntegrationDocumentation from "../../../../App/FeatureSet/Dashboard/src/Components/MicrosoftTeams/MicrosoftTeamsIntegrationDocumentation";

type ReadFileFunction = (filePath: string) => string;

const readSource: ReadFileFunction = (filePath: string): string => {
  return fs.readFileSync(filePath, "utf8");
};

type RenderDocumentationFunction = () => Promise<string>;

/*
 * MarkdownViewer is lazy-loaded and react-markdown is mocked to a div holding
 * its children, so the resolved markdown source is what lands in the DOM.
 * Returning the text makes substring assertions readable.
 */
const renderDocumentationText: RenderDocumentationFunction =
  async (): Promise<string> => {
    render(<MicrosoftTeamsIntegrationDocumentation />);

    const markdown: HTMLElement = await screen.findByTestId("react-markdown");

    return markdown.textContent || "";
  };

interface RenderIntegrationOptions {
  billingEnabled: boolean;
  isProjectConnected: boolean;
  isUserConnected: boolean;
  isAdminConsentGranted: boolean;
}

type RenderIntegrationFunction = (
  options: RenderIntegrationOptions,
) => Promise<void>;

const renderIntegration: RenderIntegrationFunction = async (
  options: RenderIntegrationOptions,
): Promise<void> => {
  mockConfigState.billingEnabled = options.billingEnabled;
  mockAuthState.isProjectConnected = options.isProjectConnected;
  mockAuthState.isUserConnected = options.isUserConnected;
  mockAuthState.isAdminConsentGranted = options.isAdminConsentGranted;

  render(
    <MicrosoftTeamsIntegration
      onConnected={() => {}}
      onDisconnected={() => {}}
    />,
  );

  /*
   * The component mounts behind a PageLoader while it fetches auth state; the
   * always-present admin-consent Card is the first thing painted once that
   * settles.
   */
  await waitFor(() => {
    expect(screen.queryAllByTestId("card").length).toBeGreaterThan(0);
  });
};

beforeEach(() => {
  mockConfigState.billingEnabled = false;
  mockAuthState.isProjectConnected = false;
  mockAuthState.isUserConnected = false;
  mockAuthState.isAdminConsentGranted = false;
});

const INSTALL_CARD_TITLE: string =
  "Action Required: Install This Deployment's App on Microsoft Teams";

const SETUP_GUIDE_TITLE: string = "Full Microsoft Teams setup guide";

describe("MicrosoftTeamsIntegration install card gating", () => {
  test("shows the install card for a project-level connection with no per-user connection", async () => {
    await renderIntegration({
      billingEnabled: false,
      isProjectConnected: true,
      isUserConnected: false,
      isAdminConsentGranted: true,
    });

    expect(await screen.findByText(INSTALL_CARD_TITLE)).toBeInTheDocument();
  });

  test("still shows the install card once the user is connected as well", async () => {
    await renderIntegration({
      billingEnabled: false,
      isProjectConnected: true,
      isUserConnected: true,
      isAdminConsentGranted: true,
    });

    expect(await screen.findByText(INSTALL_CARD_TITLE)).toBeInTheDocument();
  });

  /*
   * Admin consent is stored on the project auth token, so a user-only
   * connection can never reach the consent-completed state — the card stays
   * hidden for a reason that has nothing to do with the gate above.
   */
  test("hides the install card when only the user is connected", async () => {
    await renderIntegration({
      billingEnabled: false,
      isProjectConnected: false,
      isUserConnected: true,
      isAdminConsentGranted: true,
    });

    expect(screen.queryByText(INSTALL_CARD_TITLE)).not.toBeInTheDocument();
  });

  test("hides the install card when admin consent has not been granted", async () => {
    await renderIntegration({
      billingEnabled: false,
      isProjectConnected: true,
      isUserConnected: true,
      isAdminConsentGranted: false,
    });

    expect(screen.queryByText(INSTALL_CARD_TITLE)).not.toBeInTheDocument();
  });

  test("hides the install card on the billing-enabled (SaaS) deployment", async () => {
    await renderIntegration({
      billingEnabled: true,
      isProjectConnected: true,
      isUserConnected: true,
      isAdminConsentGranted: true,
    });

    expect(screen.queryByText(INSTALL_CARD_TITLE)).not.toBeInTheDocument();
  });
});

describe("MicrosoftTeamsIntegration setup guide availability", () => {
  test("renders the collapsible full setup guide for self-hosted", async () => {
    await renderIntegration({
      billingEnabled: false,
      isProjectConnected: true,
      isUserConnected: true,
      isAdminConsentGranted: true,
    });

    expect(await screen.findByText(SETUP_GUIDE_TITLE)).toBeInTheDocument();
  });

  test("the setup guide starts collapsed, not dumped onto a working page", async () => {
    /*
     * The guide is ~150 lines of Azure setup. Making it reachable was the fix;
     * making it unavoidable would be a new problem for every deployment whose
     * integration already works.
     *
     * CollapsibleSection keeps its children mounted and hides them with CSS, so
     * the honest assertion is the accessible expanded state rather than the
     * absence of the content from the DOM.
     */
    await renderIntegration({
      billingEnabled: false,
      isProjectConnected: true,
      isUserConnected: true,
      isAdminConsentGranted: true,
    });

    const title: HTMLElement = await screen.findByText(SETUP_GUIDE_TITLE);
    const toggle: HTMLElement | null = title.closest("[aria-expanded]");

    expect(toggle).not.toBeNull();
    expect(toggle).toHaveAttribute("aria-expanded", "false");
  });

  test("renders the setup guide even before anything is connected", async () => {
    await renderIntegration({
      billingEnabled: false,
      isProjectConnected: false,
      isUserConnected: false,
      isAdminConsentGranted: false,
    });

    expect(await screen.findByText(SETUP_GUIDE_TITLE)).toBeInTheDocument();
  });

  test("does not render the setup guide on the billing-enabled (SaaS) deployment", async () => {
    await renderIntegration({
      billingEnabled: true,
      isProjectConnected: true,
      isUserConnected: true,
      isAdminConsentGranted: true,
    });

    expect(screen.queryByText(SETUP_GUIDE_TITLE)).not.toBeInTheDocument();
  });
});

/*
 * "More Settings should look like one card instead of a card inside of a
 * card ... Please do this everywhere in the project." The setup guide's fold
 * held the whole guide card inside a card-styled fold. It is folded the way a
 * page's More settings is now - one card, the guide its section.
 */
describe("MicrosoftTeamsIntegration setup guide is one card", () => {
  const GUIDE_CARD_TITLE: string =
    "Integrating Microsoft Teams with your OneUptime Project";

  // What the guide drawn on its own says: the server has no app yet.
  const GUIDE_CARD_NOT_CONNECTED: string =
    "Microsoft Teams is not connected to OneUptime.";

  // A card's frame: the white box, its border, rounded corners and shadow.
  const FRAME_TOKENS: Array<string> = [
    "bg-white",
    "border",
    "border-gray-200",
    "rounded-xl",
    "shadow-sm",
  ];

  function framesIn(root: HTMLElement): Array<HTMLElement> {
    return [
      root,
      ...Array.from(root.querySelectorAll<HTMLElement>("*")),
    ].filter((element: HTMLElement): boolean => {
      return FRAME_TOKENS.every((token: string): boolean => {
        return element.classList.contains(token);
      });
    });
  }

  async function guide(): Promise<HTMLElement> {
    await renderIntegration({
      billingEnabled: false,
      isProjectConnected: true,
      isUserConnected: true,
      isAdminConsentGranted: true,
    });

    return await screen.findByTestId(MICROSOFT_TEAMS_SETUP_GUIDE_TEST_ID);
  }

  test("the only card frame in it is the fold's own", async () => {
    const root: HTMLElement = await guide();
    const frames: Array<HTMLElement> = framesIn(root);

    expect(frames).toHaveLength(1);
    expect(frames[0]).toHaveAttribute("data-testid", "folded-section");
  });

  test("the guide is a section of it, with a divider above it and no frame of its own", async () => {
    const root: HTMLElement = await guide();
    const cards: Array<HTMLElement> = within(root).getAllByTestId("card");

    expect(cards).toHaveLength(1);
    expect(cards[0]).toHaveAttribute("data-card-surface", "section");
    expect(cards[0]).toHaveClass("border-t", "border-gray-200");
    expect(cards[0]).not.toHaveClass("mb-5");
    expect(
      within(cards[0]!).getByTestId("card-details-heading"),
    ).toHaveTextContent(GUIDE_CARD_TITLE);
  });

  /*
   * The fold is on the page of a server that has its Microsoft Teams app,
   * often of a project already connected: its section says nothing about
   * the connection, the fold's header saying what it holds.
   */
  test("the guide's section says nothing untrue about the connection: the fold says what it is", async () => {
    const root: HTMLElement = await guide();

    expect(root).toHaveTextContent(MICROSOFT_TEAMS_SETUP_GUIDE_DESCRIPTION);
    expect(root).not.toHaveTextContent(GUIDE_CARD_NOT_CONNECTED);
  });

  test("it is a real button that starts folded and says what is in it", async () => {
    const root: HTMLElement = await guide();
    const header: HTMLElement = within(root).getByRole("button", {
      name: SETUP_GUIDE_TITLE,
    });

    expect(header).toHaveAttribute("aria-expanded", "false");
    expect(
      within(root).getByTestId("collapsible-section-summary"),
    ).toHaveTextContent(MICROSOFT_TEAMS_SETUP_GUIDE_DESCRIPTION);
    expect(MICROSOFT_TEAMS_SETUP_GUIDE_TITLE).toBe(SETUP_GUIDE_TITLE);
  });

  test("it opens to the guide, and folds again", async () => {
    const root: HTMLElement = await guide();
    const header: HTMLElement = within(root).getByRole("button", {
      name: SETUP_GUIDE_TITLE,
    });
    const body: HTMLElement = document.getElementById(
      header.getAttribute("aria-controls") as string,
    ) as HTMLElement;

    expect(body).toHaveClass("invisible");

    fireEvent.click(header);

    expect(header).toHaveAttribute("aria-expanded", "true");
    expect(body).not.toHaveClass("invisible");
    expect(body).toHaveClass("rounded-b-xl", "overflow-hidden");

    fireEvent.click(header);

    expect(header).toHaveAttribute("aria-expanded", "false");
  });

  /*
   * The guide is taller than 5,000 pixels on a desktop and twice that on a
   * phone. Under the fold's old max-h-[5000px] its end - the bot
   * configuration check, AADSTS50194 (#5202) and Other checks - was cut
   * off, with nothing to scroll to, on exactly the server where an admin
   * reads it: one already set up.
   */
  test("open, the guide is there to its end: nothing caps the fold's height", async () => {
    const root: HTMLElement = await guide();
    const header: HTMLElement = within(root).getByRole("button", {
      name: SETUP_GUIDE_TITLE,
    });
    const body: HTMLElement = document.getElementById(
      header.getAttribute("aria-controls") as string,
    ) as HTMLElement;

    fireEvent.click(header);

    const heightCaps: Array<string> = (body.getAttribute("class") || "")
      .split(" ")
      .filter((name: string): boolean => {
        return name.startsWith("max-h-");
      });

    expect(heightCaps).toEqual([]);

    const markdown: HTMLElement =
      await within(body).findByTestId("react-markdown");
    const guideText: string = markdown.textContent || "";

    expect(guideText).toContain("**Signing in fails with AADSTS50194**");
    expect(
      guideText.trim().endsWith("Please send us any at hello@oneuptime.com"),
    ).toBe(true);
  });

  test("drawn on its own, the guide is a card with its frame, as before", async () => {
    render(<MicrosoftTeamsIntegrationDocumentation />);

    const card: HTMLElement = await screen.findByTestId("card");

    expect(card).not.toHaveAttribute("data-card-surface");
    expect(card).toHaveClass("mb-5");
    expect(card.firstElementChild).toHaveClass("rounded-xl", "shadow-sm");
    // The server has no Microsoft Teams app yet, and the card says so.
    expect(card).toHaveTextContent(GUIDE_CARD_NOT_CONNECTED);
  });
});

describe("Install card markdown", () => {
  /*
   * Read from source rather than the DOM: this markdown template literal is
   * built from a template string the component only evaluates behind several
   * pieces of state, and the regression is a literal sentence of prose. A
   * source-text assertion pins the sentence itself.
   */
  const integrationSource: string = readSource(INTEGRATION_COMPONENT_PATH);

  test("no longer tells admins they can skip the installation steps", () => {
    expect(integrationSource).not.toContain("you can skip the installation");
    expect(integrationSource).not.toContain(
      "you do not need to do anything here",
    );
  });

  test("warns against assuming an existing OneUptime app is the right one", () => {
    expect(integrationSource).toContain(
      'Do not skip this because a "OneUptime" app is already in your tenant.',
    );
    expect(integrationSource).toContain("Microsoft Teams store");
    expect(integrationSource).toContain(
      "The bot is not part of the conversation roster.",
    );
  });

  /*
   * Removed: a source-text grep for the literal "${MicrosoftTeamsAppClientId}".
   * It wrote the implementation out a second time and proved nothing the next
   * test does not prove properly — that the id reaches the rendered DOM.
   */

  test("renders the interpolated client id in the install card for self-hosted", async () => {
    await renderIntegration({
      billingEnabled: false,
      isProjectConnected: true,
      isUserConnected: false,
      isAdminConsentGranted: true,
    });

    await screen.findByText(INSTALL_CARD_TITLE);

    await waitFor(() => {
      const markdownBlocks: Array<HTMLElement> =
        screen.getAllByTestId("react-markdown");

      const combinedText: string = markdownBlocks
        .map((element: HTMLElement) => {
          return element.textContent || "";
        })
        .join("\n");

      expect(combinedText).toContain(MOCK_TEAMS_CLIENT_ID);
      expect(combinedText).not.toContain("you can skip the installation");
      expect(combinedText).toContain(
        'Do not skip this because a "OneUptime" app is already in your tenant.',
      );
    });
  });
});

describe("MicrosoftTeamsIntegrationDocumentation", () => {
  test("lists TeamsAppInstallation.ReadForTeam.All as a required application permission", async () => {
    const text: string = await renderDocumentationText();

    expect(text).toContain("**Add Application Permissions**");
    expect(text).toContain("**TeamsAppInstallation.ReadForTeam.All**");

    const permissionLine: string =
      text
        .split("\n")
        .find((line: string) => {
          return line.includes("TeamsAppInstallation.ReadForTeam.All");
        })
        ?.trim() || "";

    expect(permissionLine).toContain("Required");
    expect(permissionLine.toLowerCase()).not.toContain("optional");
  });

  test("Step 8 warns against installing from the Microsoft Teams store", async () => {
    const text: string = await renderDocumentationText();

    const stepEightSection: string = text
      .split("##### Step 8")[1]!
      .split("##### Step 9")[0]!;

    expect(stepEightSection).toContain(
      'Do not install "OneUptime" from the Microsoft Teams store for a self-hosted deployment.',
    );
    expect(stepEightSection).toContain("OneUptime Cloud");
    expect(stepEightSection).toContain("MICROSOFT_TEAMS_APP_CLIENT_ID");
  });

  test("Step 9 tells the admin to add the app to every team", async () => {
    const text: string = await renderDocumentationText();

    expect(text).toContain(
      "##### Step 9: Add the App to Every Team You Want Notifications In",
    );

    const stepNineSection: string = text
      .split("##### Step 9")[1]!
      .split("##### Troubleshooting")[0]!;

    expect(stepNineSection).toContain("installation is per team");
    expect(stepNineSection).toContain("Manage team");
  });

  test("Step 9 covers private channels needing their own install and shared channels being unsupported", async () => {
    const text: string = await renderDocumentationText();

    const stepNineSection: string = text
      .split("##### Step 9")[1]!
      .split("##### Troubleshooting")[0]!;

    expect(stepNineSection).toContain("**private** channel");
    expect(stepNineSection).toContain("Manage channel");
    expect(stepNineSection).toContain(
      "A team-level install does not cover private channels",
    );
    expect(stepNineSection).toContain(
      "Microsoft Teams does not allow bots in **shared** channels",
    );
  });

  test("Troubleshooting covers the roster error and names the diagnostic permission", async () => {
    const text: string = await renderDocumentationText();

    const troubleshooting: string = text.split("##### Troubleshooting")[1]!;

    expect(troubleshooting).toContain(
      "The bot is not part of the conversation roster",
    );
    expect(troubleshooting).toContain(
      "The installed app is a different package",
    );
    expect(troubleshooting).toContain(
      "The Azure Bot has no Microsoft Teams channel",
    );
    expect(troubleshooting).toContain("TeamsAppInstallation.ReadForTeam.All");
  });

  test("Troubleshooting covers the empty-chats symptom", async () => {
    const text: string = await renderDocumentationText();

    const troubleshooting: string = text.split("##### Troubleshooting")[1]!;

    expect(troubleshooting).toContain(
      "No chats appear under Microsoft Teams Chats",
    );
    expect(troubleshooting).toContain("Refresh Chats");
  });

  /*
   * Issue #5202: this guide asked for a multitenant app while the docs asked
   * for a single-tenant one, and the account sign-in went to common, which a
   * single-tenant app is refused at (AADSTS50194). The guide and the docs
   * now ask for the same thing, and the sign-in goes to the tenant.
   */
  test("Step 2 registers the app for one organization, as the self-hosted docs do", async () => {
    const text: string = await renderDocumentationText();
    const stepTwo: string = text
      .split("##### Step 2")[1]!
      .split("##### Step 3")[0]!;
    const accountType: string =
      "**Supported account types:** Accounts in this organizational directory only (Single tenant)";

    expect(stepTwo).toContain(accountType);
    expect(text).not.toContain("Multitenant");
    expect(readSource(DOCS_MARKDOWN_PATH)).toContain(accountType);
    expect(stepTwo).toContain('"Directory (tenant) ID"');
    // A dash that sets the two apart, not a hyphen: it reads as one.
    expect(stepTwo).toContain(
      "OneUptime signs everyone in to your tenant — admins granting consent, and each person who selects **Connect my account with Microsoft Teams** — so an app registered for your organization only is all it needs.",
    );
  });

  test("Step 5 makes the Azure Bot single tenant too", async () => {
    const text: string = await renderDocumentationText();
    const stepFive: string = text
      .split("##### Step 5")[1]!
      .split("##### Step 6")[0]!;

    expect(stepFive).toContain(
      "**Type of App:** Single Tenant, with the App (client) ID and Tenant ID from your app registration",
    );
  });

  test("Step 7 says what each environment variable is, the tenant ID included", async () => {
    const text: string = await renderDocumentationText();
    const stepSeven: string = text
      .split("##### Step 7")[1]!
      .split("##### Step 8")[0]!;

    expect(stepSeven).toContain(
      "- `MICROSOFT_TEAMS_APP_CLIENT_ID` (`clientId`): the app registration's **Application (client) ID**.",
    );
    expect(stepSeven).toContain(
      "- `MICROSOFT_TEAMS_APP_CLIENT_SECRET` (`clientSecret`): the client secret's **Value** from Step 4.",
    );
    expect(stepSeven).toContain(
      "- `MICROSOFT_TEAMS_APP_TENANT_ID` (`tenantId`): the **Directory (tenant) ID**. The bot authenticates in this tenant, and people sign in to it to connect their Microsoft Teams account.",
    );
  });

  test("Troubleshooting says what AADSTS50194 means and what to check", async () => {
    const text: string = await renderDocumentationText();
    const troubleshooting: string = text.split("##### Troubleshooting")[1]!;
    const aadsts: string = troubleshooting
      .split("**Signing in fails with AADSTS50194**")[1]!
      .split("**Other checks**")[0]!;

    expect(aadsts).toContain("(`/common`)");
    expect(aadsts).toContain(
      "Older OneUptime versions sent **Connect my account with Microsoft Teams** there; this one signs people in to your tenant.",
    );
    // The configuration check says where people sign in, as the endpoint does.
    expect(troubleshooting).toContain(
      "which environment variables are set, and the tenant people sign in to when they connect their account.",
    );

    // Named in bold, as Step 7 and the docs name the Azure portal's field.
    expect(aadsts).toContain(
      "check that `MICROSOFT_TEAMS_APP_TENANT_ID` is set to the app's **Directory (tenant) ID**: a project that is not connected yet signs people in to that tenant.",
    );
  });
});

describe("Self-hosted docs markdown", () => {
  const docsMarkdown: string = readSource(DOCS_MARKDOWN_PATH);

  test("registers the app single tenant, and says where people sign in and what AADSTS50194 means", () => {
    expect(docsMarkdown).toContain(
      "- **Supported account types:** Accounts in this organizational directory only (Single tenant)",
    );
    expect(docsMarkdown).toContain(
      "signs everyone in to its tenant: admins granting consent, and each person who selects **Connect my account with Microsoft Teams**. Guests in your organization sign in with their guest account, the one Teams uses for them.",
    );
    expect(docsMarkdown).toContain("### Signing in fails with AADSTS50194");
  });

  test("does not describe TeamsAppInstallation.ReadForTeam.All as optional", () => {
    const permissionLine: string =
      docsMarkdown
        .split("\n")
        .find((line: string) => {
          return line.includes("TeamsAppInstallation.ReadForTeam.All");
        })
        ?.trim() || "";

    expect(permissionLine).not.toBe("");
    expect(permissionLine.toLowerCase()).not.toContain("optional");
    expect(permissionLine).toContain("Required");
  });
});

describe("Settings navigation path is stated consistently", () => {
  /*
   * Every one of these files tells an admin where to find the app manifest, and
   * they must all name the same place. One of them used to say
   * "Settings -> Integrations -> Microsoft Teams", which does not exist — the
   * settings side menu section is "Workspace" — and it sat three lines below a
   * blockquote insisting the manifest from that page is the only one that
   * works. Prose assertions on individual sentences did not catch it, because
   * each file was checked against itself rather than against the menu.
   */
  const NAVIGATION_SOURCES: Array<string> = [
    INTEGRATION_COMPONENT_PATH,
    DOCS_MARKDOWN_PATH,
    path.join(
      REPO_ROOT,
      "App/FeatureSet/Dashboard/src/Components/MicrosoftTeams/MicrosoftTeamsIntegrationDocumentation.tsx",
    ),
    path.join(
      REPO_ROOT,
      "App/FeatureSet/Dashboard/src/Components/MicrosoftTeams/MicrosoftTeamsChatsCard.tsx",
    ),
    ...listRustModuleFiles(
      path.resolve(REPO_ROOT, "../rust/crates/ou-notifications/src/teams"),
    ),
    path.resolve(
      REPO_ROOT,
      "../rust/crates/ou-notifications/src/router/mod.rs",
    ),
    ...listRustModuleFiles(
      path.resolve(
        REPO_ROOT,
        "../rust/crates/ou-notifications/src/router/teams_handlers.rs",
      ),
    ),
  ];

  test("the settings side menu really does call the section 'Workspace'", () => {
    const sideMenu: string = readSource(
      path.join(
        REPO_ROOT,
        "App/FeatureSet/Dashboard/src/Pages/Settings/SideMenu.tsx",
      ),
    );

    expect(sideMenu).toContain('title: "Workspace"');
  });

  test.each(NAVIGATION_SOURCES)(
    "%s never routes admins through a non-existent Integrations section",
    (sourcePath: string) => {
      const source: string = readSource(sourcePath);

      for (const wrongPath of [
        "Settings -> Integrations",
        "Settings > Integrations",
        "Settings &gt; Integrations",
        "Integrations -> Microsoft Teams",
        "Integrations > Microsoft Teams",
      ]) {
        expect(source).not.toContain(wrongPath);
      }
    },
  );
});
