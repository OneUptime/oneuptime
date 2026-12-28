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
import SettingsWhatsApp from "../../../../App/FeatureSet/AdminDashboard/src/Pages/Settings/WhatsApp/Index";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { WhatsAppTemplateIds } from "../../../Types/WhatsApp/WhatsAppTemplates";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * Comprehensive UI tests for Admin Dashboard > Settings > WhatsApp (#13015):
 * - Unconfigured 3-step Quick Connect (validation, /connect live verification,
 *   partial credential prefill/warning, offline manual modal fallback)
 * - Configured state (Connected pill, verified business identity, Send-Only /
 *   Delivery Webhooks On / Webhook Incomplete pills, Verify Connection, Edit Credentials)
 * - Message Templates card (essential templates first, Check Approval Status with
 *   and without Business Account ID, searchable/filterable Browse All Templates modal)
 * - Compact Send Test Message placeholder until connected, then inline E.164 test form
 * - Enable WhatsApp for Your Projects checklist
 * - More settings fold (collapsed by default, deep-link #delivery-status-webhook
 *   and #meta-account-ids auto-open, one-click Generate/Rotate Verify Token,
 *   Edit Webhook Settings, Edit Meta IDs)
 * - Setup Guide modal on demand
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

const VALID_TOKEN: string =
  "EAAGm0PX4ZCpsBAJ1234567890abcdefghijklmnopqrstuvwxyz987654";
const VALID_PHONE_ID: string = "123456789012345";
const VALID_WABA_ID: string = "987654321098765";
const VALID_APP_ID: string = "555666777888999";
const VALID_VERIFY_TOKEN: string = "oneuptime_verify_token_super_secret_1234";
const VALID_APP_SECRET: string = "0123456789abcdef0123456789abcdef";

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
  metaWhatsAppAccessToken?: string | undefined;
  metaWhatsAppPhoneNumberId?: string | undefined;
  metaWhatsAppBusinessAccountId?: string | undefined;
  metaWhatsAppWebhookVerifyToken?: string | undefined;
  metaWhatsAppAppId?: string | undefined;
  metaWhatsAppAppSecret?: string | undefined;
};

const makeConfig: (overrides?: ConfigOverrides) => GlobalConfig = (
  overrides: ConfigOverrides = {},
): GlobalConfig => {
  const cfg: GlobalConfig = new GlobalConfig();
  cfg._id = ObjectID.getZeroObjectID().toString();
  if (overrides.metaWhatsAppAccessToken !== undefined) {
    cfg.metaWhatsAppAccessToken = overrides.metaWhatsAppAccessToken;
  }
  if (overrides.metaWhatsAppPhoneNumberId !== undefined) {
    cfg.metaWhatsAppPhoneNumberId = overrides.metaWhatsAppPhoneNumberId;
  }
  if (overrides.metaWhatsAppBusinessAccountId !== undefined) {
    cfg.metaWhatsAppBusinessAccountId = overrides.metaWhatsAppBusinessAccountId;
  }
  if (overrides.metaWhatsAppWebhookVerifyToken !== undefined) {
    cfg.metaWhatsAppWebhookVerifyToken =
      overrides.metaWhatsAppWebhookVerifyToken;
  }
  if (overrides.metaWhatsAppAppId !== undefined) {
    cfg.metaWhatsAppAppId = overrides.metaWhatsAppAppId;
  }
  if (overrides.metaWhatsAppAppSecret !== undefined) {
    cfg.metaWhatsAppAppSecret = overrides.metaWhatsAppAppSecret;
  }
  return cfg;
};

const renderPage: () => Promise<void> = async (): Promise<void> => {
  render(
    <I18nextProvider i18n={i18nInstance}>
      <SettingsWhatsApp />
    </I18nextProvider>,
  );
  await waitFor(() => {
    expect(screen.getByTestId("whatsapp-config-card")).toBeInTheDocument();
  });
};

beforeEach(async () => {
  window.history.replaceState(null, "", "/admin/settings/whatsapp");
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
        metaWhatsAppAccessToken:
          args.data.metaWhatsAppAccessToken !== undefined
            ? args.data.metaWhatsAppAccessToken
            : currentConfig.metaWhatsAppAccessToken,
        metaWhatsAppPhoneNumberId:
          args.data.metaWhatsAppPhoneNumberId !== undefined
            ? args.data.metaWhatsAppPhoneNumberId
            : currentConfig.metaWhatsAppPhoneNumberId,
        metaWhatsAppBusinessAccountId:
          args.data.metaWhatsAppBusinessAccountId !== undefined
            ? args.data.metaWhatsAppBusinessAccountId
            : currentConfig.metaWhatsAppBusinessAccountId,
        metaWhatsAppWebhookVerifyToken:
          args.data.metaWhatsAppWebhookVerifyToken !== undefined
            ? args.data.metaWhatsAppWebhookVerifyToken
            : currentConfig.metaWhatsAppWebhookVerifyToken,
        metaWhatsAppAppId:
          args.data.metaWhatsAppAppId !== undefined
            ? args.data.metaWhatsAppAppId
            : currentConfig.metaWhatsAppAppId,
        metaWhatsAppAppSecret:
          args.data.metaWhatsAppAppSecret !== undefined
            ? args.data.metaWhatsAppAppSecret
            : currentConfig.metaWhatsAppAppSecret,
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

describe("Admin Dashboard > Settings > WhatsApp", () => {
  describe("unconfigured state and Quick Connect", () => {
    test("leads with 3-step Quick Connect, shows 2 essential templates first, keeps Send Test Message compact and Setup Guide / More settings folded", async () => {
      await renderPage();

      expect(screen.getByText("Create a system user")).toBeInTheDocument();
      expect(screen.getByText("Copy two credentials")).toBeInTheDocument();
      expect(
        screen.getByText("Connect and approve templates"),
      ).toBeInTheDocument();
      expect(
        screen.getByTestId("whatsapp-quick-token-input"),
      ).toBeInTheDocument();
      expect(
        screen.getByTestId("whatsapp-quick-phone-id-input"),
      ).toBeInTheDocument();
      expect(screen.getByTestId("whatsapp-connect-button")).toBeInTheDocument();

      // Essential templates appear in order: test notification first, verification code second.
      const templatesCard: HTMLElement = screen.getByTestId(
        "whatsapp-templates-card",
      );
      const testRow: HTMLElement = within(templatesCard).getByTestId(
        `whatsapp-essential-${WhatsAppTemplateIds.TestNotification}`,
      );
      const verifyRow: HTMLElement = within(templatesCard).getByTestId(
        `whatsapp-essential-${WhatsAppTemplateIds.VerificationCode}`,
      );
      expect(
        testRow.compareDocumentPosition(verifyRow) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();

      // Send Test Message stays compact without an active phone input or send button.
      expect(
        screen.queryByTestId("whatsapp-test-phone-input"),
      ).not.toBeInTheDocument();
      expect(
        screen.getByText(
          "Connect Meta WhatsApp above before sending a test message.",
        ),
      ).toBeInTheDocument();

      // Project activation checklist is shown.
      expect(
        screen.getByTestId("whatsapp-next-steps-card"),
      ).toBeInTheDocument();
      expect(
        screen.getByText("Turn WhatsApp on in each project"),
      ).toBeInTheDocument();

      // Setup Guide modal is closed and More settings is collapsed by default.
      expect(screen.queryByTestId("setup-guide")).not.toBeInTheDocument();
      const fold: HTMLElement = screen.getByTestId("whatsapp-more-settings");
      expect(fold.querySelector("button[aria-expanded]")).toHaveAttribute(
        "aria-expanded",
        "false",
      );
    });

    test("validates empty and malformed access tokens and phone number IDs before calling /connect", async () => {
      await renderPage();

      fireEvent.click(screen.getByTestId("whatsapp-connect-button"));
      expect(
        await screen.findByText("Access token is required."),
      ).toBeInTheDocument();
      expect(mockApiPost).not.toHaveBeenCalled();

      fireEvent.change(screen.getByTestId("whatsapp-quick-token-input"), {
        target: { value: `Bearer ${VALID_TOKEN}` },
      });
      fireEvent.click(screen.getByTestId("whatsapp-connect-button"));
      expect(
        await screen.findByText(
          /That doesn't look like a Meta WhatsApp access token/i,
        ),
      ).toBeInTheDocument();
      expect(mockApiPost).not.toHaveBeenCalled();

      fireEvent.change(screen.getByTestId("whatsapp-quick-token-input"), {
        target: { value: VALID_TOKEN },
      });
      fireEvent.change(screen.getByTestId("whatsapp-quick-phone-id-input"), {
        target: { value: "+14155551234" },
      });
      fireEvent.click(screen.getByTestId("whatsapp-connect-button"));
      expect(
        await screen.findByText(
          "Phone Number ID should contain digits only (not the phone number with + or spaces).",
        ),
      ).toBeInTheDocument();
      expect(mockApiPost).not.toHaveBeenCalled();
    });

    test("prefills partial credentials and shows an incomplete setup warning", async () => {
      currentConfig = makeConfig({
        metaWhatsAppAccessToken: VALID_TOKEN,
      });

      await renderPage();

      expect(
        screen.getByText("WhatsApp setup is incomplete."),
      ).toBeInTheDocument();
      expect(screen.getByTestId("whatsapp-quick-token-input")).toHaveValue(
        VALID_TOKEN,
      );
    });

    test("connects via /notification/whatsapp/connect and transitions to Connected state with verified business identity", async () => {
      mockApiPost.mockImplementation(async () => {
        currentConfig = makeConfig({
          metaWhatsAppAccessToken: VALID_TOKEN,
          metaWhatsAppPhoneNumberId: VALID_PHONE_ID,
        });
        return new HTTPResponse<JSONObject>(
          200,
          {
            connected: true,
            id: VALID_PHONE_ID,
            displayPhoneNumber: "+1 415-555-0199",
            verifiedName: "Acme Alerts",
            qualityRating: "GREEN",
          },
          {},
        );
      });

      await renderPage();

      fireEvent.change(screen.getByTestId("whatsapp-quick-token-input"), {
        target: { value: VALID_TOKEN },
      });
      fireEvent.change(screen.getByTestId("whatsapp-quick-phone-id-input"), {
        target: { value: VALID_PHONE_ID },
      });
      fireEvent.click(screen.getByTestId("whatsapp-connect-button"));

      await waitFor(() => {
        expect(mockApiPost).toHaveBeenCalledTimes(1);
      });
      const callArg: { url: { toString: () => string }; data: JSONObject } =
        mockApiPost.mock.calls[0]![0] as {
          url: { toString: () => string };
          data: JSONObject;
        };
      expect(callArg.url.toString()).toContain(
        "/notification/whatsapp/connect",
      );
      expect(callArg.data).toEqual({
        accessToken: VALID_TOKEN,
        phoneNumberId: VALID_PHONE_ID,
      });

      expect(
        await screen.findByTestId("whatsapp-status-pill"),
      ).toHaveTextContent("Connected");
      expect(
        screen.getByTestId("whatsapp-verified-identity"),
      ).toHaveTextContent("Acme Alerts (+1 415-555-0199)");
      expect(
        screen.getByTestId("whatsapp-webhook-mode-pill"),
      ).toHaveTextContent("Send-Only");
      expect(mockToastSuccess).toHaveBeenCalledWith(
        "Connected Acme Alerts (+1 415-555-0199)",
      );
      expect(
        screen.getByTestId("whatsapp-test-phone-input"),
      ).toBeInTheDocument();
    });

    test("surfaces server errors when /connect rejects credentials", async () => {
      mockApiPost.mockResolvedValue(
        new HTTPErrorResponse(
          400,
          { message: "Meta rejected the access token." },
          {},
        ),
      );

      await renderPage();

      fireEvent.change(screen.getByTestId("whatsapp-quick-token-input"), {
        target: { value: VALID_TOKEN },
      });
      fireEvent.change(screen.getByTestId("whatsapp-quick-phone-id-input"), {
        target: { value: VALID_PHONE_ID },
      });
      fireEvent.click(screen.getByTestId("whatsapp-connect-button"));

      expect(
        await screen.findByText(/Meta rejected the access token|Error/i),
      ).toBeInTheDocument();
      expect(
        screen.queryByTestId("whatsapp-status-pill"),
      ).not.toBeInTheDocument();
    });

    test("supports offline manual credential entry via Save credentials without verifying modal", async () => {
      await renderPage();

      fireEvent.click(screen.getByTestId("whatsapp-manual-entry-button"));

      const dialog: HTMLElement = await screen.findByRole("dialog");
      const tokenInput: HTMLElement =
        within(dialog).getByPlaceholderText("EAAG...");
      const phoneIdInput: HTMLElement =
        within(dialog).getByLabelText(/Phone Number ID/i);

      fireEvent.change(tokenInput, { target: { value: VALID_TOKEN } });
      fireEvent.change(phoneIdInput, { target: { value: VALID_PHONE_ID } });
      fireEvent.click(
        within(dialog).getByRole("button", { name: "Save Changes" }),
      );

      await waitFor(() => {
        expect(mockUpdateById).toHaveBeenCalledTimes(1);
      });
      expect(
        (mockUpdateById.mock.calls[0]![0] as { data: Partial<GlobalConfig> })
          .data,
      ).toEqual({
        metaWhatsAppAccessToken: VALID_TOKEN,
        metaWhatsAppPhoneNumberId: VALID_PHONE_ID,
        metaWhatsAppWebhookVerifyToken: "",
        metaWhatsAppAppSecret: "",
        metaWhatsAppBusinessAccountId: "",
        metaWhatsAppAppId: "",
      });

      await waitFor(() => {
        expect(mockToastSuccess).toHaveBeenCalledWith(
          "Meta WhatsApp settings saved.",
        );
      });
      expect(
        await screen.findByTestId("whatsapp-status-pill"),
      ).toHaveTextContent("Connected");
    });
  });

  describe("configured state, verification, templates, test message, and Setup Guide", () => {
    beforeEach(() => {
      currentConfig = makeConfig({
        metaWhatsAppAccessToken: VALID_TOKEN,
        metaWhatsAppPhoneNumberId: VALID_PHONE_ID,
        metaWhatsAppBusinessAccountId: VALID_WABA_ID,
      });
    });

    test("verifies saved credentials via /notification/whatsapp/verify-connection", async () => {
      mockApiPost.mockResolvedValueOnce(
        new HTTPResponse<JSONObject>(
          200,
          {
            verified: true,
            id: VALID_PHONE_ID,
            displayPhoneNumber: "+1 415-555-0199",
            verifiedName: "Acme Alerts",
          },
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
        "/notification/whatsapp/verify-connection",
      );
      expect(mockToastSuccess).toHaveBeenCalledWith(
        "Verified Acme Alerts (+1 415-555-0199)",
      );
      expect(
        await screen.findByTestId("whatsapp-verified-identity"),
      ).toHaveTextContent("Acme Alerts (+1 415-555-0199)");
    });

    test("shows Webhook Incomplete warning only when verify token and app secret are half-configured", async () => {
      currentConfig = makeConfig({
        metaWhatsAppAccessToken: VALID_TOKEN,
        metaWhatsAppPhoneNumberId: VALID_PHONE_ID,
        metaWhatsAppWebhookVerifyToken: VALID_VERIFY_TOKEN,
      });

      await renderPage();

      expect(
        screen.getByTestId("whatsapp-webhook-mode-pill"),
      ).toHaveTextContent("Webhook Incomplete");
      expect(
        screen.getByText("Delivery webhook setup is incomplete."),
      ).toBeInTheDocument();

      cleanup();

      currentConfig = makeConfig({
        metaWhatsAppAccessToken: VALID_TOKEN,
        metaWhatsAppPhoneNumberId: VALID_PHONE_ID,
        metaWhatsAppWebhookVerifyToken: VALID_VERIFY_TOKEN,
        metaWhatsAppAppSecret: VALID_APP_SECRET,
      });

      await renderPage();

      expect(
        screen.getByTestId("whatsapp-webhook-mode-pill"),
      ).toHaveTextContent("Delivery Webhooks On");
      expect(
        screen.queryByText("Delivery webhook setup is incomplete."),
      ).not.toBeInTheDocument();
    });

    test("checks template approval status via /templates-status and filters all 50 templates in Browse All Templates modal", async () => {
      mockApiPost.mockResolvedValueOnce(
        new HTTPResponse<JSONObject>(
          200,
          {
            totalRequired: 50,
            approvedCount: 1,
            pendingCount: 1,
            rejectedCount: 1,
            missingCount: 47,
            templates: [
              {
                templateId: WhatsAppTemplateIds.TestNotification,
                language: "en",
                status: "APPROVED",
              },
              {
                templateId: WhatsAppTemplateIds.VerificationCode,
                language: "en",
                status: "PENDING",
              },
              {
                templateId: WhatsAppTemplateIds.AlertCreated,
                language: "en",
                status: "REJECTED",
                rejectedReason: "TAG_CONTENT_MISMATCH",
              },
            ],
          },
          {},
        ),
      );

      await renderPage();

      fireEvent.click(
        screen.getByRole("button", { name: "Check Approval Status" }),
      );

      await waitFor(() => {
        expect(mockApiPost).toHaveBeenCalledTimes(1);
      });
      const callArg: { url: { toString: () => string }; data: JSONObject } =
        mockApiPost.mock.calls[0]![0] as {
          url: { toString: () => string };
          data: JSONObject;
        };
      expect(callArg.url.toString()).toContain(
        "/notification/whatsapp/templates-status",
      );
      expect(callArg.data).toEqual({ businessAccountId: VALID_WABA_ID });

      expect(
        await screen.findByTestId("whatsapp-templates-status-summary"),
      ).toHaveTextContent("1 Approved");
      expect(
        screen.getByTestId(
          `whatsapp-essential-status-${WhatsAppTemplateIds.TestNotification}`,
        ),
      ).toHaveTextContent("Approved");
      expect(
        screen.getByTestId(
          `whatsapp-essential-status-${WhatsAppTemplateIds.VerificationCode}`,
        ),
      ).toHaveTextContent("Pending");

      // Open Browse All Templates modal and test category filters + search + rejection reason.
      fireEvent.click(
        screen.getByRole("button", { name: "Browse All Templates" }),
      );
      const modal: HTMLElement = await screen.findByTestId(
        "whatsapp-templates-modal",
      );

      fireEvent.click(within(modal).getByTestId("whatsapp-filter-attention"));
      expect(
        within(modal).getByTestId(
          `whatsapp-template-row-${WhatsAppTemplateIds.AlertCreated}`,
        ),
      ).toHaveTextContent("Meta rejection reason: TAG_CONTENT_MISMATCH");
      expect(
        within(modal).queryByTestId(
          `whatsapp-template-row-${WhatsAppTemplateIds.TestNotification}`,
        ),
      ).not.toBeInTheDocument();

      fireEvent.click(within(modal).getByTestId("whatsapp-filter-all"));
      fireEvent.change(
        within(modal).getByTestId("whatsapp-templates-search-input"),
        { target: { value: "verification" } },
      );
      expect(
        within(modal).getByTestId(
          `whatsapp-template-row-${WhatsAppTemplateIds.VerificationCode}`,
        ),
      ).toBeInTheDocument();
      expect(
        within(modal).queryByTestId(
          `whatsapp-template-row-${WhatsAppTemplateIds.TestNotification}`,
        ),
      ).not.toBeInTheDocument();
    });

    test("prompts for Business Account ID when Check Approval Status is clicked without one, then automatically checks templates after saving", async () => {
      currentConfig = makeConfig({
        metaWhatsAppAccessToken: VALID_TOKEN,
        metaWhatsAppPhoneNumberId: VALID_PHONE_ID,
      });

      mockApiPost.mockResolvedValueOnce(
        new HTTPResponse<JSONObject>(
          200,
          {
            totalRequired: 50,
            approvedCount: 2,
            pendingCount: 0,
            rejectedCount: 0,
            missingCount: 48,
            templates: [],
          },
          {},
        ),
      );

      await renderPage();

      fireEvent.click(
        screen.getByRole("button", { name: "Check Approval Status" }),
      );

      const dialog: HTMLElement = await screen.findByRole("dialog");
      const wabaInput: HTMLElement =
        within(dialog).getByPlaceholderText("123456789012345");
      fireEvent.change(wabaInput, { target: { value: VALID_WABA_ID } });
      fireEvent.click(
        within(dialog).getByRole("button", { name: "Save Changes" }),
      );

      await waitFor(() => {
        expect(mockUpdateById).toHaveBeenCalledTimes(1);
        expect(mockApiPost).toHaveBeenCalledTimes(1);
      });
      const callArg: { url: { toString: () => string }; data: JSONObject } =
        mockApiPost.mock.calls[0]![0] as {
          url: { toString: () => string };
          data: JSONObject;
        };
      expect(callArg.url.toString()).toContain(
        "/notification/whatsapp/templates-status",
      );
      expect(callArg.data).toEqual({ businessAccountId: VALID_WABA_ID });
    });

    test("validates and sends a test message via /notification/whatsapp/test", async () => {
      mockApiPost.mockResolvedValueOnce(
        new HTTPResponse<JSONObject>(200, {}, {}),
      );

      await renderPage();

      fireEvent.click(screen.getByTestId("whatsapp-send-test-button"));
      expect(
        await screen.findByText(
          "Please enter a WhatsApp number before sending a test message.",
        ),
      ).toBeInTheDocument();
      expect(mockApiPost).not.toHaveBeenCalled();

      fireEvent.change(screen.getByTestId("whatsapp-test-phone-input"), {
        target: { value: "+14155551234" },
      });
      fireEvent.click(screen.getByTestId("whatsapp-send-test-button"));

      await waitFor(() => {
        expect(mockApiPost).toHaveBeenCalledTimes(1);
      });
      const callArg: { url: { toString: () => string }; data: JSONObject } =
        mockApiPost.mock.calls[0]![0] as {
          url: { toString: () => string };
          data: JSONObject;
        };
      expect(callArg.url.toString()).toContain("/notification/whatsapp/test");
      expect(callArg.data).toEqual({
        toPhone: "+14155551234",
        templateKey: WhatsAppTemplateIds.TestNotification,
        templateLanguageCode: "en",
      });

      expect(
        await screen.findByText(
          "Test WhatsApp message sent successfully. Check the recipient device to confirm delivery.",
        ),
      ).toBeInTheDocument();
    });

    test("opens and closes the Setup Guide modal on demand", async () => {
      await renderPage();

      expect(screen.queryByTestId("setup-guide")).not.toBeInTheDocument();

      fireEvent.click(screen.getByRole("button", { name: "Setup Guide" }));
      expect(await screen.findByTestId("setup-guide")).toBeInTheDocument();
      expect(screen.getByTestId("setup-guide")).toHaveTextContent(
        "oneuptime_test_notification",
      );

      fireEvent.click(screen.getByTestId("modal-footer-close-button"));
      await waitFor(() => {
        expect(screen.queryByTestId("setup-guide")).not.toBeInTheDocument();
      });
    });
  });

  describe("More settings: Delivery Status Webhook & Meta Account IDs", () => {
    beforeEach(() => {
      currentConfig = makeConfig({
        metaWhatsAppAccessToken: VALID_TOKEN,
        metaWhatsAppPhoneNumberId: VALID_PHONE_ID,
      });
    });

    test("opens More settings fold automatically when navigated to #delivery-status-webhook or #meta-account-ids", async () => {
      window.history.replaceState(null, "", "#delivery-status-webhook");

      await renderPage();

      await waitFor(() => {
        const fold: HTMLElement = screen.getByTestId("whatsapp-more-settings");
        const toggleButton: HTMLElement | null = fold.querySelector(
          "button[aria-expanded]",
        );
        expect(toggleButton).toHaveAttribute("aria-expanded", "true");
      });

      cleanup();
      window.history.replaceState(null, "", "#meta-account-ids");

      await renderPage();

      await waitFor(() => {
        const fold: HTMLElement = screen.getByTestId("whatsapp-more-settings");
        const toggleButton: HTMLElement | null = fold.querySelector(
          "button[aria-expanded]",
        );
        expect(toggleButton).toHaveAttribute("aria-expanded", "true");
      });
    });

    test("generates a webhook verify token with one click, edits webhook settings, and edits Meta IDs", async () => {
      mockApiPost.mockImplementationOnce(async () => {
        currentConfig = makeConfig({
          metaWhatsAppAccessToken: VALID_TOKEN,
          metaWhatsAppPhoneNumberId: VALID_PHONE_ID,
          metaWhatsAppWebhookVerifyToken: VALID_VERIFY_TOKEN,
        });
        return new HTTPResponse<JSONObject>(
          200,
          {
            verifyToken: VALID_VERIFY_TOKEN,
            webhookUrl:
              "https://status.example.com/api/notification/whatsapp/webhook",
          },
          {},
        );
      });

      await renderPage();

      fireEvent.click(screen.getByRole("button", { name: /More settings/i }));

      expect(
        await screen.findByTestId("whatsapp-webhook-url"),
      ).toHaveTextContent("/notification/whatsapp/webhook");

      // One-click Generate Verify Token
      fireEvent.click(
        screen.getByRole("button", { name: "Generate Verify Token" }),
      );

      await waitFor(() => {
        expect(mockApiPost).toHaveBeenCalledTimes(1);
      });
      const genCall: { url: { toString: () => string } } = mockApiPost.mock
        .calls[0]![0] as { url: { toString: () => string } };
      expect(genCall.url.toString()).toContain(
        "/notification/whatsapp/generate-webhook-token",
      );
      await waitFor(() => {
        expect(mockToastSuccess).toHaveBeenCalledWith(
          "Generated a new webhook verify token. Paste it into Meta's Webhooks settings.",
        );
      });

      // Button switches to Rotate Verify Token after a token exists
      expect(
        await screen.findByRole("button", { name: "Rotate Verify Token" }),
      ).toBeInTheDocument();

      // Edit Webhook Settings modal to save App Secret
      fireEvent.click(
        screen.getByRole("button", { name: "Edit Webhook Settings" }),
      );
      const webhookDialog: HTMLElement = await screen.findByRole("dialog");
      fireEvent.change(
        within(webhookDialog).getByPlaceholderText("Facebook App Secret"),
        { target: { value: VALID_APP_SECRET } },
      );
      fireEvent.click(
        within(webhookDialog).getByRole("button", { name: "Save Changes" }),
      );

      await waitFor(() => {
        expect(mockUpdateById).toHaveBeenCalledTimes(1);
      });
      expect(
        (mockUpdateById.mock.calls[0]![0] as { data: Partial<GlobalConfig> })
          .data,
      ).toEqual({
        metaWhatsAppWebhookVerifyToken: VALID_VERIFY_TOKEN,
        metaWhatsAppAppSecret: VALID_APP_SECRET,
      });

      // Edit Meta IDs modal to save Business Account ID & App ID
      fireEvent.click(screen.getByRole("button", { name: "Edit Meta IDs" }));
      const metaIdsDialog: HTMLElement = await screen.findByRole("dialog");
      fireEvent.change(
        within(metaIdsDialog).getByPlaceholderText("123456789012345"),
        { target: { value: VALID_WABA_ID } },
      );
      fireEvent.change(
        within(metaIdsDialog).getByPlaceholderText("987654321098765"),
        { target: { value: VALID_APP_ID } },
      );
      fireEvent.click(
        within(metaIdsDialog).getByRole("button", { name: "Save Changes" }),
      );

      await waitFor(() => {
        expect(mockUpdateById).toHaveBeenCalledTimes(2);
      });
      expect(
        await screen.findByTestId("whatsapp-business-account-id-value"),
      ).toHaveTextContent(VALID_WABA_ID);
      expect(screen.getByTestId("whatsapp-app-id-value")).toHaveTextContent(
        VALID_APP_ID,
      );
    });
  });
});
