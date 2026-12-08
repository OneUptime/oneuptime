import { JSONObject } from "../JSON";

/*
 * HOW A CUSTOM NOTIFICATION CHANNEL DELIVERS PAGES (#13419).
 *
 * Every existing channel delivers over HTTP webhooks ("http"). Enterprise
 * installations that run an internal MQTT broker (Mosquitto, EMQX, HiveMQ,
 * VerneMQ) can also configure a native MQTT channel ("mqtt") so internal
 * mobile apps and alerting receivers subscribe directly without deploying an
 * HTTP-to-MQTT sidecar bridge.
 *
 * Pure, with no Node or browser APIs.
 */

export enum CustomChannelTransport {
  Http = "http",
  Mqtt = "mqtt",
}

export const DEFAULT_CUSTOM_CHANNEL_TRANSPORT: CustomChannelTransport =
  CustomChannelTransport.Http;

export const DEFAULT_MQTT_TOPIC_TEMPLATE: string =
  "oneuptime/pages/{{user.email}}";

export const DEFAULT_MQTT_QOS: 0 | 1 | 2 = 1;

export const DEFAULT_MQTT_CLIENT_ID_PREFIX: string = "oneuptime";

export type MqttQosLevel = 0 | 1 | 2;

export const MQTT_ALLOWED_SCHEMES: ReadonlyArray<string> = [
  "mqtt",
  "mqtts",
  "ws",
  "wss",
];

// Maximum UTF-8 byte length of an MQTT 3.1.1 / 5.0 topic name.
export const MAX_MQTT_TOPIC_BYTES: number = 65535;

export const MQTT_TOPIC_TEMPLATE_TOKENS: ReadonlyArray<string> = [
  "user.id",
  "user.email",
  "project.id",
  "event",
  "recordType",
  "channel.id",
];

export interface MqttTopicTemplateContext {
  userId?: string | null | undefined;
  userEmail?: string | null | undefined;
  projectId?: string | null | undefined;
  event?: string | null | undefined;
  recordType?: string | null | undefined;
  channelId?: string | null | undefined;
}

const TOKEN_PATTERN: RegExp = /\{\{\s*([a-zA-Z0-9_.]+)\s*\}\}/g;
const WILDCARD_OR_SLASH_PATTERN: RegExp = /[+#/\\]/g;
const STATIC_WILDCARD_PATTERN: RegExp = /[+#]/;
const CLIENT_ID_SAFE_PATTERN: RegExp = /^[a-zA-Z0-9._-]{1,40}$/;

const hasControlCharacters: (text: string) => boolean = (
  text: string,
): boolean => {
  for (let i: number = 0; i < text.length; i++) {
    const code: number = text.charCodeAt(i);
    if (code <= 0x1f || code === 0x7f) {
      return true;
    }
  }
  return false;
};

const stripControlCharacters: (text: string) => string = (
  text: string,
): string => {
  let out: string = "";
  for (let i: number = 0; i < text.length; i++) {
    const code: number = text.charCodeAt(i);
    if (code > 0x1f && code !== 0x7f) {
      out += text[i];
    }
  }
  return out;
};

export const isCustomChannelTransport: (
  value: unknown,
) => value is CustomChannelTransport = (
  value: unknown,
): value is CustomChannelTransport => {
  return (
    value === CustomChannelTransport.Http ||
    value === CustomChannelTransport.Mqtt
  );
};

export const normalizeCustomChannelTransport: (
  value: unknown,
) => CustomChannelTransport = (value: unknown): CustomChannelTransport => {
  if (value === CustomChannelTransport.Mqtt) {
    return CustomChannelTransport.Mqtt;
  }

  return CustomChannelTransport.Http;
};

export const isValidMqttQos: (value: unknown) => value is MqttQosLevel = (
  value: unknown,
): value is MqttQosLevel => {
  return value === 0 || value === 1 || value === 2;
};

export const normalizeMqttQos: (value: unknown) => MqttQosLevel = (
  value: unknown,
): MqttQosLevel => {
  if (value === 0 || value === "0") {
    return 0;
  }

  if (value === 2 || value === "2") {
    return 2;
  }

  return 1;
};

/*
 * Sanitizes a single interpolated value before placing it into an MQTT topic
 * segment so user-controlled fields (such as an email address or name) can
 * never inject MQTT wildcards (+, #), topic hierarchy separators (/), or
 * control/null bytes.
 */
export const sanitizeMqttTopicSegmentValue: (
  raw: string | null | undefined,
  fallback?: string,
) => string = (
  raw: string | null | undefined,
  fallback: string = "unknown",
): string => {
  const cleaned: string = stripControlCharacters(String(raw ?? ""))
    .replace(WILDCARD_OR_SLASH_PATTERN, "_")
    .trim();

  if (!cleaned) {
    return fallback;
  }

  return cleaned;
};

export const validateMqttTopicTemplate: (
  template: string | null | undefined,
) => string | null = (template: string | null | undefined): string | null => {
  const trimmed: string = typeof template === "string" ? template.trim() : "";

  if (!trimmed) {
    return "An MQTT topic template is required.";
  }

  if (STATIC_WILDCARD_PATTERN.test(trimmed) || hasControlCharacters(trimmed)) {
    return "MQTT topic templates cannot contain wildcards (+, #) or control characters.";
  }

  // Validate that any {{...}} placeholders reference supported tokens.
  const tokenMatcher: RegExp = new RegExp(TOKEN_PATTERN.source, "g");
  let match: RegExpExecArray | null = tokenMatcher.exec(trimmed);

  while (match !== null) {
    const tokenName: string = match[1] || "";

    if (!MQTT_TOPIC_TEMPLATE_TOKENS.includes(tokenName)) {
      return `Unsupported MQTT topic template variable "{{${tokenName}}}". Supported variables: ${MQTT_TOPIC_TEMPLATE_TOKENS.map(
        (token: string): string => {
          return `{{${token}}}`;
        },
      ).join(", ")}.`;
    }

    match = tokenMatcher.exec(trimmed);
  }

  return null;
};

export const validateMqttClientIdPrefix: (
  prefix: string | null | undefined,
) => string | null = (prefix: string | null | undefined): string | null => {
  if (prefix === undefined || prefix === null) {
    return null;
  }

  const trimmed: string = prefix.trim();

  if (!trimmed) {
    return null;
  }

  if (!CLIENT_ID_SAFE_PATTERN.test(trimmed)) {
    return "MQTT client ID prefix must be 1 to 40 letters, digits, dots, underscores, or hyphens.";
  }

  return null;
};

export const renderMqttTopicTemplate: (
  template: string,
  context: MqttTopicTemplateContext,
) => string = (template: string, context: MqttTopicTemplateContext): string => {
  const validationError: string | null = validateMqttTopicTemplate(template);

  if (validationError) {
    throw new Error(validationError);
  }

  const values: Record<string, string> = {
    "user.id": sanitizeMqttTopicSegmentValue(context.userId, "unknown"),
    "user.email": sanitizeMqttTopicSegmentValue(context.userEmail, "unknown"),
    "project.id": sanitizeMqttTopicSegmentValue(context.projectId, "none"),
    event: sanitizeMqttTopicSegmentValue(context.event, "event"),
    recordType: sanitizeMqttTopicSegmentValue(context.recordType, "none"),
    "channel.id": sanitizeMqttTopicSegmentValue(context.channelId, "unknown"),
  };

  const rendered: string = template
    .trim()
    .replace(TOKEN_PATTERN, (_whole: string, key: string): string => {
      return values[key] ?? "unknown";
    });

  if (
    STATIC_WILDCARD_PATTERN.test(rendered) ||
    hasControlCharacters(rendered) ||
    !rendered
  ) {
    throw new Error("Rendered MQTT topic is invalid.");
  }

  // Enforce the MQTT specification's 65535-byte UTF-8 topic length ceiling.
  const utf8Length: number =
    typeof TextEncoder !== "undefined"
      ? new TextEncoder().encode(rendered).length
      : rendered.length;

  if (utf8Length > MAX_MQTT_TOPIC_BYTES) {
    throw new Error(
      `Rendered MQTT topic exceeds the maximum length of ${MAX_MQTT_TOPIC_BYTES} bytes.`,
    );
  }

  return rendered;
};

export const extractMqttTopicContextFromPayload: (data: {
  payload: JSONObject;
  eventType: string;
  channelId: string;
}) => MqttTopicTemplateContext = (data: {
  payload: JSONObject;
  eventType: string;
  channelId: string;
}): MqttTopicTemplateContext => {
  const payload: JSONObject = data.payload || {};
  const user: JSONObject | null =
    payload["user"] && typeof payload["user"] === "object"
      ? (payload["user"] as JSONObject)
      : null;
  const project: JSONObject | null =
    payload["project"] && typeof payload["project"] === "object"
      ? (payload["project"] as JSONObject)
      : null;

  return {
    userId: typeof user?.["id"] === "string" ? user["id"] : undefined,
    userEmail: typeof user?.["email"] === "string" ? user["email"] : undefined,
    projectId: typeof project?.["id"] === "string" ? project["id"] : undefined,
    event:
      typeof payload["event"] === "string" && payload["event"]
        ? payload["event"]
        : data.eventType,
    recordType:
      typeof payload["recordType"] === "string"
        ? payload["recordType"]
        : undefined,
    channelId: data.channelId,
  };
};
