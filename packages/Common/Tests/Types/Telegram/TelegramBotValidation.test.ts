import { describe, expect, test } from "@jest/globals";
import {
  isValidTelegramBotToken,
  isValidTelegramBotUsername,
  isValidTelegramWebhookSecret,
  normalizeTelegramBotUsername,
} from "../../../Types/Telegram/TelegramBotValidation";

describe("TelegramBotValidation", () => {
  describe("isValidTelegramBotToken", () => {
    test("accepts standard BotFather tokens with digits, colon, and 20-80 alphanumeric/_/- characters", () => {
      expect(
        isValidTelegramBotToken(
          "8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321",
        ),
      ).toBe(true);
      expect(
        isValidTelegramBotToken("123456:abcdefghijklmnopqrstuvwxyz_0123456789"),
      ).toBe(true);
      expect(
        isValidTelegramBotToken(
          "  8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321  ",
        ),
      ).toBe(true);
    });

    test("rejects empty strings, pasted curl commands, whitespace, and malformed tokens", () => {
      expect(isValidTelegramBotToken("")).toBe(false);
      expect(isValidTelegramBotToken("   ")).toBe(false);
      expect(
        isValidTelegramBotToken(
          "curl -X POST https://api.telegram.org/bot123:abc/setWebhook",
        ),
      ).toBe(false);
      expect(isValidTelegramBotToken("12345:short")).toBe(false);
      expect(
        isValidTelegramBotToken("abc:ABCdefGHIjklMNOpqrsTUVwxyz01234567"),
      ).toBe(false);
      expect(
        isValidTelegramBotToken(
          "8012345678:ABCdefGHIjklMNOpqrsTUVwxyz 0987654321",
        ),
      ).toBe(false);
    });
  });

  describe("normalizeTelegramBotUsername & isValidTelegramBotUsername", () => {
    test("strips leading @ and whitespace", () => {
      expect(normalizeTelegramBotUsername("@OneUptimeAlertsBot")).toBe(
        "OneUptimeAlertsBot",
      );
      expect(normalizeTelegramBotUsername("  @@MyAlertsBot  ")).toBe(
        "MyAlertsBot",
      );
      expect(normalizeTelegramBotUsername("")).toBe("");
    });

    test("validates 5-32 character usernames starting with a letter", () => {
      expect(isValidTelegramBotUsername("OneUptimeAlertsBot")).toBe(true);
      expect(isValidTelegramBotUsername("@oneuptime_bot")).toBe(true);
      expect(isValidTelegramBotUsername("a1234")).toBe(true);
      expect(isValidTelegramBotUsername("a123")).toBe(false);
      expect(isValidTelegramBotUsername("1startsWithDigit")).toBe(false);
      expect(isValidTelegramBotUsername("has-hyphen_bot")).toBe(false);
      expect(isValidTelegramBotUsername("has space bot")).toBe(false);
      expect(isValidTelegramBotUsername("a".repeat(33))).toBe(false);
    });
  });

  describe("isValidTelegramWebhookSecret", () => {
    test("accepts 32-100 URL-safe characters matching Telegram setWebhook requirements", () => {
      expect(isValidTelegramWebhookSecret("a".repeat(32))).toBe(true);
      expect(isValidTelegramWebhookSecret("A_b-1".repeat(20))).toBe(true);
      expect(isValidTelegramWebhookSecret("  " + "x".repeat(43) + "  ")).toBe(
        true,
      );
    });

    test("rejects secrets shorter than 32 chars, longer than 100 chars, or with disallowed characters", () => {
      expect(isValidTelegramWebhookSecret("")).toBe(false);
      expect(isValidTelegramWebhookSecret("a".repeat(31))).toBe(false);
      expect(isValidTelegramWebhookSecret("a".repeat(101))).toBe(false);
      expect(isValidTelegramWebhookSecret("a".repeat(30) + " !")).toBe(false);
      expect(isValidTelegramWebhookSecret("a".repeat(31) + "/")).toBe(false);
    });
  });
});
