/*
 * Validation rules shared between the Admin Dashboard Telegram settings form
 * and the Notification service's Telegram setup endpoints.
 */

// Telegram bot tokens look like "8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321".
export const TELEGRAM_BOT_TOKEN_PATTERN: RegExp =
  /^\d{6,}:[A-Za-z0-9_-]{30,}$/;

// Telegram usernames are 5-32 chars, letters/digits/underscores, starting with a letter.
export const TELEGRAM_BOT_USERNAME_PATTERN: RegExp =
  /^[A-Za-z][A-Za-z0-9_]{4,31}$/;

// Telegram setWebhook secret_token allows [A-Za-z0-9_-]; OneUptime enforces 32-100 chars.
export const TELEGRAM_WEBHOOK_SECRET_MIN_LENGTH: number = 32;
export const TELEGRAM_WEBHOOK_SECRET_MAX_LENGTH: number = 100;
export const TELEGRAM_WEBHOOK_SECRET_PATTERN: RegExp = /^[A-Za-z0-9_-]+$/;

export function isValidTelegramWebhookSecret(value: unknown): value is string {
  if (typeof value !== "string") {
    return false;
  }

  const normalized: string = value.trim();

  return (
    normalized.length >= TELEGRAM_WEBHOOK_SECRET_MIN_LENGTH &&
    normalized.length <= TELEGRAM_WEBHOOK_SECRET_MAX_LENGTH &&
    TELEGRAM_WEBHOOK_SECRET_PATTERN.test(normalized)
  );
}

export function isValidTelegramBotToken(value: unknown): value is string {
  if (typeof value !== "string") {
    return false;
  }

  return TELEGRAM_BOT_TOKEN_PATTERN.test(value.trim());
}

export function normalizeTelegramBotUsername(value: unknown): string {
  if (typeof value !== "string") {
    return "";
  }

  return value.trim().replace(/^@/, "");
}

export function isValidTelegramBotUsername(value: unknown): boolean {
  const normalized: string = normalizeTelegramBotUsername(value);

  return TELEGRAM_BOT_USERNAME_PATTERN.test(normalized);
}
