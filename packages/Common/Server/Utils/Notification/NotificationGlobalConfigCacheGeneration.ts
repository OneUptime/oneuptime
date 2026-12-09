import CacheGenerations from "../../Infrastructure/CacheGenerations";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import Select from "../../Types/Database/Select";
import {
  GLOBAL_CALL_AND_SMS_GATEWAY_SELECT,
  GLOBAL_SMS_AND_CALL_PROVIDER_SELECT,
  GLOBAL_TWILIO_CONFIG_SELECT,
} from "../TwilioConfigSelect";

const NOTIFICATION_GLOBAL_CONFIG_CACHE_KEY: string =
  "notification-global-config";

/*
 * Superset of all GlobalConfig columns cached by Notification/Config getters
 * (email, SendGrid, HTTP mail providers, Twilio, Meta WhatsApp, Telegram),
 * and by TelegramUpdatePolling (whether to poll Telegram, #12338).
 * Shared between Notification/Config and GlobalConfigService so every cached
 * column is automatically watched for live invalidation.
 */
export const NOTIFICATION_GLOBAL_CONFIG_SELECT: Select<GlobalConfig> = {
  emailServerType: true,
  smtpFromEmail: true,
  smtpHost: true,
  smtpPort: true,
  smtpUsername: true,
  smtpPassword: true,
  isSMTPSecure: true,
  smtpFromName: true,
  smtpTransportType: true,
  smtpAuthType: true,
  smtpClientId: true,
  smtpClientSecret: true,
  smtpTokenUrl: true,
  smtpScope: true,
  smtpOAuthProviderType: true,
  amazonSesAuthenticationType: true,
  amazonSesAccessKeyId: true,
  amazonSesSecretAccessKey: true,
  amazonSesRegion: true,
  amazonSesFromEmail: true,
  amazonSesFromName: true,
  mailgunApiKey: true,
  mailgunDomain: true,
  mailgunRegion: true,
  mailgunFromEmail: true,
  mailgunFromName: true,
  postmarkServerToken: true,
  postmarkFromEmail: true,
  postmarkFromName: true,
  resendApiKey: true,
  resendFromEmail: true,
  resendFromName: true,
  sendgridApiKey: true,
  sendgridFromEmail: true,
  sendgridFromName: true,
  // What the server's mail service signs its events with (#12950, EmailEvents).
  sendgridEventWebhookVerificationKey: true,
  mailgunWebhookSigningKey: true,
  postmarkWebhookUsername: true,
  postmarkWebhookPassword: true,
  resendWebhookSigningSecret: true,
  amazonSesEventTopicArns: true,
  ...GLOBAL_TWILIO_CONFIG_SELECT,
  ...GLOBAL_CALL_AND_SMS_GATEWAY_SELECT,
  ...GLOBAL_SMS_AND_CALL_PROVIDER_SELECT,
  metaWhatsAppAccessToken: true,
  metaWhatsAppPhoneNumberId: true,
  metaWhatsAppBusinessAccountId: true,
  metaWhatsAppAppId: true,
  metaWhatsAppAppSecret: true,
  telegramBotToken: true,
  telegramBotUsername: true,
  telegramWebhookSecretToken: true,
  telegramPollForUpdates: true,
};

const NOTIFICATION_GLOBAL_CONFIG_COLUMNS: ReadonlyArray<string> = Object.keys(
  NOTIFICATION_GLOBAL_CONFIG_SELECT,
);

export function isNotificationGlobalConfigTouched(data: unknown): boolean {
  if (!data || typeof data !== "object") {
    return false;
  }

  const record: Record<string, unknown> = data as Record<string, unknown>;

  return NOTIFICATION_GLOBAL_CONFIG_COLUMNS.some((column: string): boolean => {
    return record[column] !== undefined;
  });
}

/*
 * Shared cache generation for Notification/Config's cached GlobalConfig row.
 *
 * When GlobalConfig is updated in Admin Dashboard (rotating SMTP, SendGrid,
 * SES, Mailgun, Postmark, Resend, Twilio, Meta WhatsApp, or Telegram
 * credentials, or turning Telegram polling on or off),
 * GlobalConfigService.onUpdateSuccess bumps this generation:
 *   - immediately in the local process (both via local invalidation listeners
 *     and CacheGenerations' own token), and
 *   - across all replicas via Redis + Redis Pub/Sub push invalidation.
 */
export default class NotificationGlobalConfigCacheGeneration {
  private static readonly generations: CacheGenerations = new CacheGenerations({
    namespace: "notification-global-config-generation",
    ttlSeconds: 24 * 60 * 60,
    maxKeys: 16,
    description: "notification global config",
  });

  private static readonly localListeners: Set<() => void> = new Set();

  public static onLocalInvalidate(listener: () => void): () => void {
    this.localListeners.add(listener);

    return (): void => {
      this.localListeners.delete(listener);
    };
  }

  public static async get(): Promise<string> {
    return await this.generations.get(NOTIFICATION_GLOBAL_CONFIG_CACHE_KEY);
  }

  public static async bump(): Promise<void> {
    for (const listener of this.localListeners) {
      try {
        listener();
      } catch {
        // Local cache listeners must never fail a GlobalConfig write.
      }
    }

    await this.generations.bump([NOTIFICATION_GLOBAL_CONFIG_CACHE_KEY]);
  }

  // Drops everything this process remembers. For tests.
  public static clear(): void {
    this.generations.clear();
  }
}
