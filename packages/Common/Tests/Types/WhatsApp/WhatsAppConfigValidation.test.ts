import { describe, expect, test } from "@jest/globals";
import {
  WhatsAppTemplateCatalogEntry,
  WhatsAppTemplateGroup,
  extractWhatsAppTemplateVariables,
  getWhatsAppTemplateCatalog,
  getWhatsAppTemplateGroup,
  isValidMetaWhatsAppAccessToken,
  isValidMetaWhatsAppAppSecret,
  isValidMetaWhatsAppNumericId,
  isValidMetaWhatsAppWebhookVerifyToken,
  toWhatsAppTemplateFriendlyName,
} from "../../../Types/WhatsApp/WhatsAppConfigValidation";
import {
  AuthenticationTemplates,
  WhatsAppTemplateIds,
} from "../../../Types/WhatsApp/WhatsAppTemplates";

describe("WhatsAppConfigValidation", () => {
  describe("isValidMetaWhatsAppAccessToken", () => {
    test("accepts valid Meta System User and sandbox tokens", () => {
      expect(
        isValidMetaWhatsAppAccessToken(
          "EAAGm0PX4ZCpsBAJ1234567890abcdefghijklmnopqrstuvwxyz",
        ),
      ).toBe(true);
      expect(
        isValidMetaWhatsAppAccessToken(
          "  EAAGm0PX4ZCpsBAJ1234567890abcdefghijklmnopqrstuvwxyz  ",
        ),
      ).toBe(true);
    });

    test("rejects short tokens, whitespace, Bearer prefix, URLs, and curl commands", () => {
      expect(isValidMetaWhatsAppAccessToken("")).toBe(false);
      expect(isValidMetaWhatsAppAccessToken("too-short")).toBe(false);
      expect(
        isValidMetaWhatsAppAccessToken(
          "Bearer EAAGm0PX4ZCpsBAJ1234567890abcdefghijklmnopqrstuvwxyz",
        ),
      ).toBe(false);
      expect(
        isValidMetaWhatsAppAccessToken(
          "BearerEAAGm0PX4ZCpsBAJ1234567890abcdefghijklmnopqrstuvwxyz",
        ),
      ).toBe(false);
      expect(
        isValidMetaWhatsAppAccessToken(
          "https://graph.facebook.com/v23.0/123456789012345/messages",
        ),
      ).toBe(false);
      expect(
        isValidMetaWhatsAppAccessToken(
          "curl-X-POST-https://graph.facebook.com/v23.0",
        ),
      ).toBe(false);
      expect(
        isValidMetaWhatsAppAccessToken("EAAGtoken with spaces inside 123456"),
      ).toBe(false);
    });
  });

  describe("isValidMetaWhatsAppNumericId", () => {
    test("accepts numeric Meta IDs of 5-32 digits", () => {
      expect(isValidMetaWhatsAppNumericId("123456789012345")).toBe(true);
      expect(isValidMetaWhatsAppNumericId(" 987654321098765 ")).toBe(true);
      expect(isValidMetaWhatsAppNumericId("12345")).toBe(true);
    });

    test("rejects formatted phone numbers, letters, path traversal, and short/long values", () => {
      expect(isValidMetaWhatsAppNumericId("")).toBe(false);
      expect(isValidMetaWhatsAppNumericId("1234")).toBe(false);
      expect(isValidMetaWhatsAppNumericId("+11234567890")).toBe(false);
      expect(isValidMetaWhatsAppNumericId("123-456-7890")).toBe(false);
      expect(isValidMetaWhatsAppNumericId("12345/messages")).toBe(false);
      expect(isValidMetaWhatsAppNumericId("EAAG1234567890")).toBe(false);
      expect(isValidMetaWhatsAppNumericId("1".repeat(33))).toBe(false);
    });
  });

  describe("isValidMetaWhatsAppWebhookVerifyToken", () => {
    test("accepts printable verify tokens between 8 and 256 characters", () => {
      expect(
        isValidMetaWhatsAppWebhookVerifyToken("oneuptime_verify_token_1234"),
      ).toBe(true);
      expect(isValidMetaWhatsAppWebhookVerifyToken("12345678")).toBe(true);
    });

    test("rejects empty, short, control-character, and overly long tokens", () => {
      expect(isValidMetaWhatsAppWebhookVerifyToken("")).toBe(false);
      expect(isValidMetaWhatsAppWebhookVerifyToken("short")).toBe(false);
      expect(isValidMetaWhatsAppWebhookVerifyToken("valid_token\nline2")).toBe(
        false,
      );
      expect(isValidMetaWhatsAppWebhookVerifyToken("a".repeat(257))).toBe(
        false,
      );
    });
  });

  describe("isValidMetaWhatsAppAppSecret", () => {
    test("accepts valid Meta App Secrets", () => {
      expect(
        isValidMetaWhatsAppAppSecret("0123456789abcdef0123456789abcdef"),
      ).toBe(true);
    });

    test("rejects short secrets or secrets with spaces", () => {
      expect(isValidMetaWhatsAppAppSecret("")).toBe(false);
      expect(isValidMetaWhatsAppAppSecret("too-short-123")).toBe(false);
      expect(isValidMetaWhatsAppAppSecret("0123456789abcdef 01234567")).toBe(
        false,
      );
    });
  });

  describe("template catalog helpers", () => {
    test("toWhatsAppTemplateFriendlyName splits camelCase and snake_case", () => {
      expect(toWhatsAppTemplateFriendlyName("TestNotification")).toBe(
        "Test Notification",
      );
      expect(toWhatsAppTemplateFriendlyName("alert_episode_created")).toBe(
        "alert episode created",
      );
    });

    test("extractWhatsAppTemplateVariables returns sorted unique variable names", () => {
      expect(
        extractWhatsAppTemplateVariables(
          "Alert {{alert_title}} in {{project_name}} ({{alert_title}})",
        ),
      ).toEqual(["alert_title", "project_name"]);
      expect(extractWhatsAppTemplateVariables("No placeholders here")).toEqual(
        [],
      );
    });

    test("getWhatsAppTemplateGroup categorizes essential, on-call, and owner templates", () => {
      expect(
        getWhatsAppTemplateGroup(WhatsAppTemplateIds.TestNotification),
      ).toBe(WhatsAppTemplateGroup.Essential);
      expect(
        getWhatsAppTemplateGroup(WhatsAppTemplateIds.VerificationCode),
      ).toBe(WhatsAppTemplateGroup.Essential);
      expect(getWhatsAppTemplateGroup(WhatsAppTemplateIds.AlertCreated)).toBe(
        WhatsAppTemplateGroup.OnCall,
      );
      expect(
        getWhatsAppTemplateGroup(WhatsAppTemplateIds.IncidentCreated),
      ).toBe(WhatsAppTemplateGroup.OnCall);
      expect(
        getWhatsAppTemplateGroup(
          WhatsAppTemplateIds.IncidentOwnerAddedNotification,
        ),
      ).toBe(WhatsAppTemplateGroup.Owner);
    });

    test("getWhatsAppTemplateCatalog exposes every WhatsAppTemplateIds entry with accurate counts and metadata", () => {
      const catalog: ReadonlyArray<WhatsAppTemplateCatalogEntry> =
        getWhatsAppTemplateCatalog();
      const allIds: Array<string> = Object.values(WhatsAppTemplateIds);

      expect(catalog.length).toBe(allIds.length);
      expect(
        catalog.filter((entry: WhatsAppTemplateCatalogEntry): boolean => {
          return entry.group === WhatsAppTemplateGroup.Essential;
        }),
      ).toHaveLength(2);
      expect(
        catalog.filter((entry: WhatsAppTemplateCatalogEntry): boolean => {
          return entry.group === WhatsAppTemplateGroup.OnCall;
        }),
      ).toHaveLength(4);

      const authEntries: Array<WhatsAppTemplateCatalogEntry> = catalog.filter(
        (entry: WhatsAppTemplateCatalogEntry): boolean => {
          return entry.isAuthentication;
        },
      );
      expect(authEntries.length).toBe(AuthenticationTemplates.size);
      expect(
        authEntries.some((entry: WhatsAppTemplateCatalogEntry): boolean => {
          return entry.templateId === WhatsAppTemplateIds.VerificationCode;
        }),
      ).toBe(true);

      // Returns frozen cached reference on subsequent calls.
      expect(getWhatsAppTemplateCatalog()).toBe(catalog);
    });
  });
});
