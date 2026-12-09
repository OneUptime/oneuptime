import WhatsAppTemplateMessages, {
  AuthenticationTemplates,
  WhatsAppTemplateId,
  WhatsAppTemplateIds,
  WhatsAppTemplateLanguage,
} from "./WhatsAppTemplates";
import {
  TemplatePlaceholder,
  findTemplatePlaceholders,
} from "../../Utils/TemplatePlaceholders";

/*
 * Meta Graph API numeric IDs (Phone Number ID, Business Account ID / WABA ID,
 * and App ID) are pure decimal digits. Rejecting non-digits prevents path
 * injection into Graph API URLs and catches common paste mistakes such as
 * entering a formatted phone number (+1...) or access token.
 */
const META_NUMERIC_ID_REGEX: RegExp = /^\d{5,32}$/;

/*
 * Meta access tokens are opaque ASCII strings (no whitespace or control
 * characters). System User tokens typically start with "EAA" and are ~180+
 * characters, while shorter test/sandbox tokens are still >= 20 characters.
 */
const META_ACCESS_TOKEN_REGEX: RegExp = /^[\x21-\x7E]{20,4096}$/;

/*
 * Webhook verify tokens are matched against Meta's hub.verify_token query
 * parameter. Disallow control characters and enforce a sensible length.
 */
const META_WEBHOOK_VERIFY_TOKEN_REGEX: RegExp = /^[\x20-\x7E]{8,256}$/;

/*
 * Meta App Secrets are opaque ASCII secrets (typically 32 hex chars) with no
 * whitespace or control characters.
 */
const META_APP_SECRET_REGEX: RegExp = /^[\x21-\x7E]{16,256}$/;

export function isValidMetaWhatsAppAccessToken(raw: string): boolean {
  const trimmed: string = raw.trim();

  if (!META_ACCESS_TOKEN_REGEX.test(trimmed)) {
    return false;
  }

  const lower: string = trimmed.toLowerCase();

  if (
    lower.startsWith("http://") ||
    lower.startsWith("https://") ||
    lower.startsWith("bearer") ||
    lower.startsWith("curl")
  ) {
    return false;
  }

  return true;
}

export function isValidMetaWhatsAppNumericId(raw: string): boolean {
  return META_NUMERIC_ID_REGEX.test(raw.trim());
}

export function isValidMetaWhatsAppWebhookVerifyToken(raw: string): boolean {
  const trimmed: string = raw.trim();

  return META_WEBHOOK_VERIFY_TOKEN_REGEX.test(trimmed);
}

export function isValidMetaWhatsAppAppSecret(raw: string): boolean {
  return META_APP_SECRET_REGEX.test(raw.trim());
}

export enum WhatsAppTemplateGroup {
  Essential = "Essential",
  OnCall = "OnCall",
  Owner = "Owner",
}

export interface WhatsAppTemplateCatalogEntry {
  enumKey: keyof typeof WhatsAppTemplateIds;
  templateId: WhatsAppTemplateId;
  friendlyName: string;
  language: string;
  body: string;
  variables: Array<string>;
  group: WhatsAppTemplateGroup;
  isAuthentication: boolean;
}

const ESSENTIAL_TEMPLATE_IDS: ReadonlySet<WhatsAppTemplateId> = new Set([
  WhatsAppTemplateIds.TestNotification,
  WhatsAppTemplateIds.VerificationCode,
]);

const ON_CALL_TEMPLATE_IDS: ReadonlySet<WhatsAppTemplateId> = new Set([
  WhatsAppTemplateIds.AlertCreated,
  WhatsAppTemplateIds.AlertEpisodeCreated,
  WhatsAppTemplateIds.IncidentCreated,
  WhatsAppTemplateIds.IncidentEpisodeCreated,
]);

export function toWhatsAppTemplateFriendlyName(value: string): string {
  return value
    .replace(/([a-z0-9])([A-Z])/g, "$1 $2")
    .replace(/_/g, " ")
    .replace(/\s+/g, " ")
    .trim();
}

export function extractWhatsAppTemplateVariables(
  template: string,
): Array<string> {
  const placeholders: Array<TemplatePlaceholder> =
    findTemplatePlaceholders(template);

  if (placeholders.length === 0) {
    return [];
  }

  const uniqueVariables: Set<string> = new Set<string>();

  for (const placeholder of placeholders) {
    const variable: string = placeholder.inner.trim();

    if (variable) {
      uniqueVariables.add(variable);
    }
  }

  return Array.from(uniqueVariables).sort((a: string, b: string) => {
    return a.localeCompare(b);
  });
}

export function getWhatsAppTemplateGroup(
  templateId: WhatsAppTemplateId,
): WhatsAppTemplateGroup {
  if (ESSENTIAL_TEMPLATE_IDS.has(templateId)) {
    return WhatsAppTemplateGroup.Essential;
  }

  if (ON_CALL_TEMPLATE_IDS.has(templateId)) {
    return WhatsAppTemplateGroup.OnCall;
  }

  return WhatsAppTemplateGroup.Owner;
}

let cachedCatalog: ReadonlyArray<WhatsAppTemplateCatalogEntry> | null = null;

export function getWhatsAppTemplateCatalog(): ReadonlyArray<WhatsAppTemplateCatalogEntry> {
  if (cachedCatalog) {
    return cachedCatalog;
  }

  const templateKeys: Array<keyof typeof WhatsAppTemplateIds> = Object.keys(
    WhatsAppTemplateIds,
  ) as Array<keyof typeof WhatsAppTemplateIds>;

  cachedCatalog = Object.freeze(
    templateKeys.map(
      (
        enumKey: keyof typeof WhatsAppTemplateIds,
      ): WhatsAppTemplateCatalogEntry => {
        const templateId: WhatsAppTemplateId = WhatsAppTemplateIds[enumKey];
        const body: string = WhatsAppTemplateMessages[templateId];
        const language: string = WhatsAppTemplateLanguage[templateId] || "en";

        return {
          enumKey,
          templateId,
          friendlyName: toWhatsAppTemplateFriendlyName(enumKey.toString()),
          language,
          body,
          variables: extractWhatsAppTemplateVariables(body),
          group: getWhatsAppTemplateGroup(templateId),
          isAuthentication: AuthenticationTemplates.has(templateId),
        };
      },
    ),
  );

  return cachedCatalog;
}
