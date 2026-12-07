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
  within,
} from "@testing-library/react";
import fs from "fs";
import { createInstance, i18n } from "i18next";
import path from "path";
import React, { ReactElement, ReactNode } from "react";
import { I18nextProvider } from "react-i18next";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * Comprehensive UI tests for Admin Dashboard > Settings > Telegram (#13016):
 * - Unconfigured Quick Connect flow (validation, /connect auto-detect, manual modal fallback)
 * - Configured state (status pills, @username link, Verify Connection, Edit Bot, Send Test Message)
 * - Conditional warning alert only when polling is off AND no webhook secret is set
 * - Setup Guide modal on demand
 * - More settings fold (collapsed by default, live polling toggle, one-click Register Webhook,
 *   Rotate Secret, Check Status with error readout, Edit Secret modal, collapsed manual curl fallback)
 */

jest.setTimeout(60000);

const mockGetItem: MockFunction = getJestMockFunction();
const mockUpdateById: MockFunction = getJestMockFunction();
const mockApiPost: MockFunction = getJestMockFunction();
const mockToastSuccess: MockFunction = getJestMockFunction();
const mockToastError: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return mockGetItem(...args);
      },
      updateById: (...args: Array<unknown>): unknown => {
        return mockUpdateById(...args);
      },
      getCommonHeaders: (): Record<string, string> => {
        return {};
      },
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<unknown>): unknown => {
        return mockApiPost(...args);
      },
      getFriendlyMessage: (error: unknown): string => {
        if (error instanceof Error) {
          return error.message;
        }
        if (
          error &&
          typeof error === "object" &&
          "message" in error &&
          typeof (error as { message?: unknown }).message === "string"
        ) {
          return (error as { message: string }).message;
        }
        return String(error);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Toast", () => {
  return {
    __esModule: true,
    default: {
      success: (...args: Array<unknown>): unknown => {
        return mockToastSuccess(...args);
      },
      error: (...args: Array<unknown>): unknown => {
        return mockToastError(...args);
      },
    },
  };
});

interface MockPageProps {
  children?: ReactNode | undefined;
}

jest.mock("../../../UI/Components/Page/Page", () => {
  return {
    __esModule: true,
    default: (props: MockPageProps): ReactElement => {
      return <main data-testid="admin-page">{props.children}</main>;
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/SideMenu",
  () => {
    return {
      __esModule: true,
      default: (): null => {
        return null;
      },
    };
  },
);

interface MockMarkdownProps {
  text: string;
  readingDirection?: string | undefined;
}

jest.mock("../../../UI/Components/Markdown.tsx/LazyMarkdownViewer", () => {
  return {
    __esModule: true,
    default: (props: MockMarkdownProps): ReactElement => {
      return (
        <pre data-testid="setup-guide" dir={props.readingDirection}>
          {props.text}
        </pre>
      );
    },
  };
});

import SettingsTelegram from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/Telegram/Index";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";

const VALID_TOKEN: string = "8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321";
const VALID_SECRET: string = "super_secure_webhook_secret_token_1234567890";

const ENGLISH_LOCALE: Record<string, unknown> = JSON.parse(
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

let currentConfig: GlobalConfig;
let i18nInstance: i18n;

// The settings a test gives the page: one left out, or undefined, stays unset.
type ConfigOverrides = {
  telegramBotToken?: string | undefined;
  telegramBotUsername?: string | undefined;
  telegramPollForUpdates?: boolean | undefined;
  telegramWebhookSecretToken?: string | undefined;
};

const makeConfig: (overrides?: ConfigOverrides) => GlobalConfig = (
  overrides: ConfigOverrides = {},
): GlobalConfig => {
  const cfg: GlobalConfig = new GlobalConfig();
  cfg._id = ObjectID.getZeroObjectID().toString();
  if (overrides.telegramBotToken !== undefined) {
    cfg.telegramBotToken = overrides.telegramBotToken;
  }
  if (overrides.telegramBotUsername !== undefined) {
    cfg.telegramBotUsername = overrides.telegramBotUsername;
  }
  if (overrides.telegramPollForUpdates !== undefined) {
    cfg.telegramPollForUpdates = overrides.telegramPollForUpdates;
  }
  if (overrides.telegramWebhookSecretToken !== undefined) {
    cfg.telegramWebhookSecretToken = overrides.telegramWebhookSecretToken;
  }
  return cfg;
};

const renderPage: () => Promise<void> = async (): Promise<void> => {
  render(
    <I18nextProvider i18n={i18nInstance}>
      <SettingsTelegram />
    </I18nextProvider>,
  );
  await waitFor(() => {
    expect(screen.getByTestId("telegram-bot-card")).toBeInTheDocument();
  });
};

beforeEach(async () => {
  currentConfig = makeConfig();
  mockGetItem.mockReset();
  mockUpdateById.mockReset();
  mockApiPost.mockReset();
  mockToastSuccess.mockReset();
  mockToastError.mockReset();

  mockGetItem.mockImplementation(async (): Promise<GlobalConfig> => {
    return currentConfig;
  });

  mockUpdateById.mockImplementation(
    async (args: { data: Partial<GlobalConfig> }): Promise<GlobalConfig> => {
      currentConfig = makeConfig({
        telegramBotToken:
          args.data.telegramBotToken !== undefined
            ? args.data.telegramBotToken
            : currentConfig.telegramBotToken,
        telegramBotUsername:
          args.data.telegramBotUsername !== undefined
            ? args.data.telegramBotUsername
            : currentConfig.telegramBotUsername,
        telegramPollForUpdates:
          args.data.telegramPollForUpdates !== undefined
            ? args.data.telegramPollForUpdates
            : currentConfig.telegramPollForUpdates,
        telegramWebhookSecretToken:
          args.data.telegramWebhookSecretToken !== undefined
            ? args.data.telegramWebhookSecretToken
            : currentConfig.telegramWebhookSecretToken,
      });
      return currentConfig;
    },
  );

  i18nInstance = createInstance();
  await i18nInstance.init({
    lng: "en",
    fallbackLng: "en",
    resources: { en: { translation: ENGLISH_LOCALE } },
    interpolation: { escapeValue: false },
  });
});

afterEach(() => {
  cleanup();
  window.history.replaceState(null, "", "/");
});

describe("Admin Dashboard > Settings > Telegram", () => {
  describe("unconfigured state and Quick Connect", () => {
    test("leads with the 3-step Quick Connect card, keeps Setup Guide and More settings folded", async () => {
      await renderPage();

      expect(screen.getByText("Create a bot")).toBeInTheDocument();
      expect(screen.getByText("Copy the bot token")).toBeInTheDocument();
      expect(screen.getByText("Connect below")).toBeInTheDocument();
      expect(
        screen.getByTestId("telegram-quick-token-input"),
      ).toBeInTheDocument();
      expect(screen.getByTestId("telegram-connect-button")).toBeInTheDocument();

      // Send Test Message stays compact until a bot is connected.
      expect(
        screen.queryByTestId("telegram-test-chat-id-input"),
      ).not.toBeInTheDocument();
      expect(
        screen.getByText(
          "Connect a Telegram bot above before sending a test message.",
        ),
      ).toBeInTheDocument();

      // Setup Guide modal is closed and More settings is collapsed by default.
      expect(screen.queryByTestId("setup-guide")).not.toBeInTheDocument();
      expect(
        screen.getByRole("button", { name: /More settings/i }),
      ).toHaveAttribute("aria-expanded", "false");
    });

    test("validates empty and malformed tokens before calling /notification/telegram/connect", async () => {
      await renderPage();

      fireEvent.click(screen.getByTestId("telegram-connect-button"));
      expect(
        await screen.findByText("Bot token is required."),
      ).toBeInTheDocument();
      expect(mockApiPost).not.toHaveBeenCalled();

      fireEvent.change(screen.getByTestId("telegram-quick-token-input"), {
        target: { value: "curl -X POST https://api.telegram.org/bot123" },
      });
      fireEvent.click(screen.getByTestId("telegram-connect-button"));

      expect(
        await screen.findByText(/That doesn't look like a Telegram bot token/i),
      ).toBeInTheDocument();
      expect(mockApiPost).not.toHaveBeenCalled();
    });

    test("connects bot via /notification/telegram/connect, auto-detects username, and transitions to Connected state", async () => {
      mockApiPost.mockImplementation(async () => {
        currentConfig = makeConfig({
          telegramBotToken: VALID_TOKEN,
          telegramBotUsername: "OneUptimeAlertsBot",
          telegramPollForUpdates: true,
        });
        return new HTTPResponse<JSONObject>(
          200,
          {
            botUsername: "OneUptimeAlertsBot",
            pollForUpdates: true,
          },
          {},
        );
      });

      await renderPage();

      fireEvent.change(screen.getByTestId("telegram-quick-token-input"), {
        target: { value: VALID_TOKEN },
      });
      fireEvent.click(screen.getByTestId("telegram-connect-button"));

      await waitFor(() => {
        expect(mockApiPost).toHaveBeenCalledTimes(1);
      });

      const callArg: { url: { toString: () => string }; data: JSONObject } =
        mockApiPost.mock.calls[0]![0] as {
          url: { toString: () => string };
          data: JSONObject;
        };
      expect(callArg.url.toString()).toContain(
        "/notification/telegram/connect",
      );
      expect(callArg.data).toEqual({
        botToken: VALID_TOKEN,
        enablePolling: true,
      });

      expect(
        await screen.findByTestId("telegram-status-pill"),
      ).toHaveTextContent("Connected");
      expect(screen.getByTestId("telegram-bot-link")).toHaveAttribute(
        "href",
        "https://t.me/OneUptimeAlertsBot",
      );
      expect(screen.getByTestId("telegram-mode-pill")).toHaveTextContent(
        "Polling",
      );
      expect(mockToastSuccess).toHaveBeenCalledWith(
        "Connected @OneUptimeAlertsBot",
      );
      expect(
        screen.getByTestId("telegram-test-chat-id-input"),
      ).toBeInTheDocument();
    });

    test("surfaces server errors when /notification/telegram/connect rejects a token", async () => {
      mockApiPost.mockResolvedValue(
        new HTTPErrorResponse(
          400,
          { message: "Telegram rejected the bot token." },
          {},
        ),
      );

      await renderPage();

      fireEvent.change(screen.getByTestId("telegram-quick-token-input"), {
        target: { value: VALID_TOKEN },
      });
      fireEvent.click(screen.getByTestId("telegram-connect-button"));

      expect(
        await screen.findByText(/Telegram rejected the bot token|Error/i),
      ).toBeInTheDocument();
      expect(
        screen.queryByTestId("telegram-status-pill"),
      ).not.toBeInTheDocument();
    });

    test("supports manual bot token + username entry for offline servers and defaults new setups to polling", async () => {
      await renderPage();

      fireEvent.click(screen.getByTestId("telegram-manual-entry-button"));

      const dialog: HTMLElement = await screen.findByRole("dialog");
      const tokenInput: HTMLElement = within(dialog).getByPlaceholderText(
        "8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321",
      );
      const usernameInput: HTMLElement =
        within(dialog).getByPlaceholderText("OneUptimeAlertsBot");

      fireEvent.change(tokenInput, { target: { value: VALID_TOKEN } });
      fireEvent.change(usernameInput, {
        target: { value: "@OfflineAlertsBot" },
      });

      fireEvent.click(
        within(dialog).getByRole("button", { name: "Save Changes" }),
      );

      await waitFor(() => {
        expect(mockUpdateById).toHaveBeenCalledTimes(1);
      });

      const updateArg: { data: Partial<GlobalConfig> } = mockUpdateById.mock
        .calls[0]![0] as { data: Partial<GlobalConfig> };
      expect(updateArg.data).toEqual({
        telegramBotToken: VALID_TOKEN,
        telegramBotUsername: "OfflineAlertsBot",
        telegramPollForUpdates: true,
      });

      await waitFor(() => {
        expect(mockToastSuccess).toHaveBeenCalledWith(
          "Telegram bot settings saved.",
        );
      });
      expect(
        await screen.findByTestId("telegram-status-pill"),
      ).toHaveTextContent("Connected");
    });
  });

  describe("configured state, verification, test message, and Setup Guide modal", () => {
    beforeEach(() => {
      currentConfig = makeConfig({
        telegramBotToken: VALID_TOKEN,
        telegramBotUsername: "OneUptimeAlertsBot",
        telegramPollForUpdates: true,
      });
    });

    test("verifies the saved bot via /notification/telegram/verify-bot", async () => {
      mockApiPost.mockResolvedValue(
        new HTTPResponse<JSONObject>(
          200,
          { botUsername: "OneUptimeAlertsBot" },
          {},
        ),
      );

      await renderPage();

      fireEvent.click(
        screen.getByRole("button", { name: "Verify Connection" }),
      );

      await waitFor(() => {
        expect(mockApiPost).toHaveBeenCalledTimes(1);
      });

      const callArg: { url: { toString: () => string } } = mockApiPost.mock
        .calls[0]![0] as { url: { toString: () => string } };
      expect(callArg.url.toString()).toContain(
        "/notification/telegram/verify-bot",
      );
      expect(mockToastSuccess).toHaveBeenCalledWith(
        "Verified @OneUptimeAlertsBot",
      );
    });

    test("validates and sends a test message via /notification/telegram/test", async () => {
      mockApiPost.mockResolvedValue(
        new HTTPResponse<JSONObject>(200, { sent: true }, {}),
      );

      await renderPage();

      fireEvent.click(screen.getByTestId("telegram-send-test-button"));
      expect(
        await screen.findByText(
          "Please enter a Telegram chat ID before sending a test message.",
        ),
      ).toBeInTheDocument();
      expect(mockApiPost).not.toHaveBeenCalled();

      fireEvent.change(screen.getByTestId("telegram-test-chat-id-input"), {
        target: { value: "987654321" },
      });
      fireEvent.click(screen.getByTestId("telegram-send-test-button"));

      await waitFor(() => {
        expect(mockApiPost).toHaveBeenCalledTimes(1);
      });

      const callArg: { url: { toString: () => string }; data: JSONObject } =
        mockApiPost.mock.calls[0]![0] as {
          url: { toString: () => string };
          data: JSONObject;
        };
      expect(callArg.url.toString()).toContain("/notification/telegram/test");
      expect(callArg.data).toEqual({ toChatId: "987654321" });

      expect(
        await screen.findByText(
          "Test Telegram message sent successfully. Check the recipient device to confirm delivery.",
        ),
      ).toBeInTheDocument();
      expect(mockToastSuccess).toHaveBeenCalledWith(
        "Test Telegram message sent successfully. Check the recipient device to confirm delivery.",
      );
    });

    test("opens and closes the Setup Guide modal on demand", async () => {
      await renderPage();

      expect(screen.queryByTestId("setup-guide")).not.toBeInTheDocument();

      fireEvent.click(screen.getByRole("button", { name: "Setup Guide" }));

      expect(await screen.findByTestId("setup-guide")).toBeInTheDocument();
      expect(screen.getByTestId("setup-guide")).toHaveTextContent(
        "### 1. Create a bot and connect it",
      );

      fireEvent.click(screen.getByTestId("modal-footer-close-button"));
      await waitFor(() => {
        expect(screen.queryByTestId("setup-guide")).not.toBeInTheDocument();
      });
    });

    test("shows the warning banner only when polling is off and no webhook secret is set", async () => {
      currentConfig = makeConfig({
        telegramBotToken: VALID_TOKEN,
        telegramBotUsername: "OneUptimeAlertsBot",
        telegramPollForUpdates: false,
        telegramWebhookSecretToken: "",
      });

      await renderPage();

      expect(
        screen.getByText("Account linking needs polling or a webhook."),
      ).toBeInTheDocument();
      expect(screen.getByTestId("telegram-mode-pill")).toHaveTextContent(
        "Webhook Mode",
      );

      cleanup();

      currentConfig = makeConfig({
        telegramBotToken: VALID_TOKEN,
        telegramBotUsername: "OneUptimeAlertsBot",
        telegramPollForUpdates: false,
        telegramWebhookSecretToken: VALID_SECRET,
      });

      await renderPage();

      expect(
        screen.queryByText("Account linking needs polling or a webhook."),
      ).not.toBeInTheDocument();
    });
  });

  describe("More settings: polling toggle and one-click webhook registration", () => {
    beforeEach(() => {
      currentConfig = makeConfig({
        telegramBotToken: VALID_TOKEN,
        telegramBotUsername: "OneUptimeAlertsBot",
        telegramPollForUpdates: true,
      });
    });

    test("toggles Poll Telegram for Messages off, registers webhook with one click, rotates secret, checks status, and toggles manual curl", async () => {
      await renderPage();

      // Expand More settings.
      fireEvent.click(screen.getByRole("button", { name: /More settings/i }));

      const pollToggle: HTMLElement = await screen.findByTestId(
        "telegram-poll-toggle",
      );
      expect(
        screen.queryByTestId("telegram-webhook-panel"),
      ).not.toBeInTheDocument();

      // Turn polling off -> saves immediately and opens Webhook controls.
      fireEvent.click(pollToggle);

      await waitFor(() => {
        expect(mockUpdateById).toHaveBeenCalledTimes(1);
      });
      expect(
        (mockUpdateById.mock.calls[0]![0] as { data: Partial<GlobalConfig> })
          .data,
      ).toEqual({
        telegramPollForUpdates: false,
      });
      expect(mockToastSuccess).toHaveBeenCalledWith(
        "Polling turned off. Register a webhook below to receive messages.",
      );
      expect(
        await screen.findByTestId("telegram-webhook-panel"),
      ).toBeInTheDocument();
      expect(screen.getByTestId("telegram-webhook-url")).toHaveTextContent(
        "/notification/telegram/webhook",
      );

      // Register Webhook with one click.
      mockApiPost.mockImplementationOnce(async () => {
        currentConfig = makeConfig({
          telegramBotToken: VALID_TOKEN,
          telegramBotUsername: "OneUptimeAlertsBot",
          telegramPollForUpdates: false,
          telegramWebhookSecretToken: VALID_SECRET,
        });
        return new HTTPResponse<JSONObject>(
          200,
          { registered: true, secretGenerated: true },
          {},
        );
      });

      fireEvent.click(screen.getByTestId("telegram-register-webhook-button"));

      await waitFor(() => {
        expect(mockApiPost).toHaveBeenCalledTimes(1);
      });
      const regCall: { url: { toString: () => string }; data: JSONObject } =
        mockApiPost.mock.calls[0]![0] as {
          url: { toString: () => string };
          data: JSONObject;
        };
      expect(regCall.url.toString()).toContain(
        "/notification/telegram/register-webhook",
      );
      expect(regCall.data["rotateSecret"]).toBe(false);
      await waitFor(() => {
        expect(mockToastSuccess).toHaveBeenCalledWith(
          "Registered webhook with Telegram.",
        );
      });
      expect(
        await screen.findByTestId("telegram-webhook-status"),
      ).toHaveTextContent("Registered");

      // Rotate Secret now appears once a secret is saved.
      mockApiPost.mockImplementationOnce(async () => {
        return new HTTPResponse<JSONObject>(
          200,
          { registered: true, secretGenerated: true },
          {},
        );
      });

      fireEvent.click(
        screen.getByTestId("telegram-rotate-webhook-secret-button"),
      );

      await waitFor(() => {
        expect(mockApiPost).toHaveBeenCalledTimes(2);
      });
      const rotateCall: { data: JSONObject } = mockApiPost.mock
        .calls[1]![0] as {
        data: JSONObject;
      };
      expect(rotateCall.data["rotateSecret"]).toBe(true);
      await waitFor(() => {
        expect(mockToastSuccess).toHaveBeenCalledWith(
          "Rotated webhook secret and updated Telegram.",
        );
      });

      // Check Status displays pending updates and last Telegram error.
      mockApiPost.mockResolvedValueOnce(
        new HTTPResponse<JSONObject>(
          200,
          {
            url: "https://oneuptime.example.com/api/notification/telegram/webhook",
            hasCustomCertificate: false,
            pendingUpdateCount: 3,
            lastErrorMessage: "Wrong response from the webhook: 502",
          },
          {},
        ),
      );

      fireEvent.click(screen.getByTestId("telegram-check-webhook-button"));

      await waitFor(() => {
        expect(screen.getByTestId("telegram-webhook-status")).toHaveTextContent(
          "Pending updates: 3",
        );
      });
      expect(screen.getByTestId("telegram-webhook-status")).toHaveTextContent(
        "Last Telegram error: Wrong response from the webhook: 502",
      );

      // Manual curl command stays hidden until explicitly revealed.
      expect(
        screen.queryByTestId("telegram-manual-curl-box"),
      ).not.toBeInTheDocument();
      fireEvent.click(screen.getByTestId("telegram-toggle-manual-curl"));
      expect(
        await screen.findByTestId("telegram-manual-curl-box"),
      ).toHaveTextContent("setWebhook");
      fireEvent.click(screen.getByTestId("telegram-toggle-manual-curl"));
      expect(
        screen.queryByTestId("telegram-manual-curl-box"),
      ).not.toBeInTheDocument();
    });

    test("validates and saves a custom webhook secret via Edit Secret modal", async () => {
      currentConfig = makeConfig({
        telegramBotToken: VALID_TOKEN,
        telegramBotUsername: "OneUptimeAlertsBot",
        telegramPollForUpdates: false,
      });

      await renderPage();

      fireEvent.click(screen.getByRole("button", { name: /More settings/i }));
      fireEvent.click(await screen.findByTestId("telegram-edit-secret-button"));

      const secretInput: HTMLElement = await screen.findByPlaceholderText(
        "e.g. a 32+ char random string",
      );

      // Too short -> client validation rejects before saving.
      fireEvent.change(secretInput, { target: { value: "too-short" } });
      fireEvent.click(screen.getByRole("button", { name: "Save Changes" }));

      expect(
        await screen.findByText(
          "Webhook secret token must be 32-100 characters and contain only letters, numbers, underscores, or hyphens.",
        ),
      ).toBeInTheDocument();
      expect(mockUpdateById).not.toHaveBeenCalled();

      // Valid secret -> saves cleanly.
      fireEvent.change(secretInput, { target: { value: VALID_SECRET } });
      fireEvent.click(screen.getByRole("button", { name: "Save Changes" }));

      await waitFor(() => {
        expect(mockUpdateById).toHaveBeenCalledTimes(1);
      });
      expect(
        (mockUpdateById.mock.calls[0]![0] as { data: Partial<GlobalConfig> })
          .data,
      ).toEqual({
        telegramWebhookSecretToken: VALID_SECRET,
      });
      await waitFor(() => {
        expect(mockToastSuccess).toHaveBeenCalledWith("Webhook secret saved.");
      });
    });

    test("opens the More settings fold automatically when navigated to #incoming-messages", async () => {
      window.history.replaceState(null, "", "#incoming-messages");

      await renderPage();

      await waitFor(() => {
        const fold: HTMLElement = screen.getByTestId("telegram-more-settings");
        const toggleButton: HTMLElement | null = fold.querySelector(
          "button[aria-expanded]",
        );
        expect(toggleButton).toHaveAttribute("aria-expanded", "true");
      });
    });
  });
});
