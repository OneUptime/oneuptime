import {
  HttpTemplateAuthType,
  HttpTemplateMethod,
  HttpTemplatePresetKind,
  isValidHttpUrl,
  VALID_HTTP_TEMPLATE_AUTH_TYPES,
  VALID_HTTP_TEMPLATE_METHODS,
} from "Common/Types/CallAndSMS/CallAndSmsProviderConfig";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import Phone from "Common/Types/Phone";
import {
  HttpTemplateEscapeMode,
  HttpTemplateVariables,
  inferEscapeModeFromContentType,
  renderHeaderValue,
  renderTemplate,
} from "./HttpTemplateRenderer";

export type HttpTemplateChannel = "sms" | "call";

export interface BuiltHttpTemplateRequest {
  providerLabel: string;
  preset: HttpTemplatePresetKind;
  url: string;
  method: HttpTemplateMethod;
  headers: Record<string, string>;
  body?: string | undefined;
  timeoutMs?: number | undefined;
  tls?:
    | {
        ca?: string | undefined;
        rejectUnauthorized?: boolean | undefined;
      }
    | undefined;
  responseIdJsonPath?: string | undefined;
  successBodyPattern?: string | undefined;
  fromNumber?: Phone | undefined;
  secretsToScrub: Array<string>;
}

const SMSEAGLE_SMS_PATH: string = "/api/v2/messages/sms";
const SMSEAGLE_CALL_PATH: string = "/api/v2/calls/tts";
const SMSEAGLE_DEFAULT_BODY: string = '{"to":["{{to}}"],"text":"{{message}}"}';

const TELTONIKA_RUTOS_SMS_PATH: string = "/api/messages/actions/send";
const TELTONIKA_CGI_SMS_PATH: string = "/cgi-bin/sms_send";
const TELTONIKA_DEFAULT_BODY: string =
  '{"data":{"number":"{{to}}","message":"{{message}}"}}';

const CUSTOM_DEFAULT_JSON_BODY: string =
  '{"to":"{{to}}","message":"{{message}}","from":"{{from}}","id":"{{id}}"}';
const CUSTOM_DEFAULT_FORM_BODY: string =
  "to={{to}}&message={{message}}&from={{from}}&id={{id}}";
const CUSTOM_DEFAULT_TEXT_BODY: string = "{{message}}";

const HEADER_NAME_PATTERN: RegExp = /^[!#$%&'*+\-.^_`|~0-9a-zA-Z]+$/;

/*
 * A {{placeholder}} of the endpoint URL a project typed, or a "{{" that
 * starts none, which is left as it is: tried alone, the placeholder read on
 * to the next "}" from every "{{" before it, each try reading the same
 * characters again - on a run of "{" with no "}", a time that grew with the
 * square of its length (as GroupingRuleEpisodeTemplate's clearPlaceholders
 * reads them).
 */
const PLACEHOLDER_OR_UNCLOSED: RegExp = /\{\{([^}]+)\}\}|\{\{[^}]*/g;

function readString(
  obj: JSONObject | undefined,
  ...keys: Array<string>
): string {
  if (!obj) {
    return "";
  }

  for (const key of keys) {
    const val: unknown = obj[key];

    if (typeof val === "string" && val.trim().length > 0) {
      return val.trim();
    }
  }

  return "";
}

function readRawString(
  obj: JSONObject | undefined,
  ...keys: Array<string>
): string {
  if (!obj) {
    return "";
  }

  for (const key of keys) {
    const val: unknown = obj[key];

    if (typeof val === "string" && val.length > 0) {
      return val;
    }
  }

  return "";
}

function readNumber(
  obj: JSONObject | undefined,
  key: string,
): number | undefined {
  if (!obj) {
    return undefined;
  }

  const val: unknown = obj[key];

  if (typeof val === "number" && Number.isFinite(val)) {
    return val;
  }

  if (typeof val === "string" && val.trim().length > 0) {
    const parsed: number = Number(val.trim());
    return Number.isFinite(parsed) ? parsed : undefined;
  }

  return undefined;
}

function readBoolean(
  obj: JSONObject | undefined,
  key: string,
): boolean | undefined {
  if (!obj) {
    return undefined;
  }

  const val: unknown = obj[key];

  if (typeof val === "boolean") {
    return val;
  }

  if (typeof val === "string") {
    const lower: string = val.trim().toLowerCase();

    if (lower === "true") {
      return true;
    }

    if (lower === "false") {
      return false;
    }
  }

  return undefined;
}

function readCustomHeaders(
  config: JSONObject | undefined,
): Record<string, string> {
  if (!config) {
    return {};
  }

  const raw: unknown = config["customHeaders"];

  if (!raw) {
    return {};
  }

  let parsed: unknown = raw;

  if (typeof raw === "string") {
    const trimmed: string = raw.trim();

    if (!trimmed) {
      return {};
    }

    try {
      parsed = JSON.parse(trimmed);
    } catch {
      throw new BadDataException(
        "HTTP Template: Custom Headers must be a valid JSON object.",
      ).asUserError();
    }
  }

  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
    throw new BadDataException(
      "HTTP Template: Custom Headers must be a key-value map.",
    ).asUserError();
  }

  const result: Record<string, string> = {};

  for (const [key, value] of Object.entries(
    parsed as Record<string, unknown>,
  )) {
    const cleanKey: string = key.trim();

    if (!cleanKey || !HEADER_NAME_PATTERN.test(cleanKey)) {
      throw new BadDataException(
        `HTTP Template: Invalid custom header name "${key}".`,
      ).asUserError();
    }

    if (value !== undefined && value !== null) {
      result[cleanKey] = String(value);
    }
  }

  return result;
}

export function normalizeHttpTemplatePreset(
  raw: string | undefined,
): HttpTemplatePresetKind {
  const normalized: string = (raw || "").trim().toLowerCase();

  if (normalized === "smseagle") {
    return "smseagle";
  }

  if (normalized === "teltonika") {
    return "teltonika";
  }

  return "custom";
}

function resolveEndpointUrl(data: {
  preset: HttpTemplatePresetKind;
  channel: HttpTemplateChannel;
  url: string;
  callUrl: string;
}): string {
  const baseInput: string =
    data.channel === "call" ? data.callUrl || data.url : data.url;

  if (!baseInput) {
    throw new BadDataException(
      "HTTP Template: Endpoint URL is required.",
    ).asUserError();
  }

  // If template placeholders appear in the query string, validate using the portion before placeholders.
  const urlForValidation: string = baseInput.replace(
    PLACEHOLDER_OR_UNCLOSED,
    (whole: string, inner: string | undefined): string => {
      return inner === undefined ? whole : "val";
    },
  );

  if (!isValidHttpUrl(urlForValidation)) {
    throw new BadDataException(
      "HTTP Template: Endpoint URL must be a valid http:// or https:// URL.",
    ).asUserError();
  }

  if (data.preset === "smseagle") {
    const parsed: globalThis.URL = new globalThis.URL(urlForValidation);
    const hasCustomPath: boolean =
      parsed.pathname !== "/" && parsed.pathname !== "";

    if (data.channel === "sms") {
      if (!hasCustomPath) {
        return `${baseInput.replace(/\/+$/, "")}${SMSEAGLE_SMS_PATH}`;
      }

      return baseInput;
    }

    // Call channel on SMSEagle
    if (data.callUrl) {
      return data.callUrl;
    }

    if (baseInput.endsWith(SMSEAGLE_SMS_PATH)) {
      return `${baseInput.slice(0, -SMSEAGLE_SMS_PATH.length)}${SMSEAGLE_CALL_PATH}`;
    }

    if (!hasCustomPath) {
      return `${baseInput.replace(/\/+$/, "")}${SMSEAGLE_CALL_PATH}`;
    }

    return baseInput;
  }

  if (data.preset === "teltonika") {
    const parsed: globalThis.URL = new globalThis.URL(urlForValidation);
    const hasCustomPath: boolean =
      parsed.pathname !== "/" && parsed.pathname !== "";

    if (!hasCustomPath) {
      return `${baseInput.replace(/\/+$/, "")}${TELTONIKA_RUTOS_SMS_PATH}`;
    }

    return baseInput;
  }

  return baseInput;
}

function appendQueryParams(
  urlString: string,
  extraParams: Array<[string, string]>,
): string {
  if (extraParams.length === 0) {
    return urlString;
  }

  const parsed: globalThis.URL = new globalThis.URL(urlString);

  for (const [key, value] of extraParams) {
    if (!parsed.searchParams.has(key)) {
      parsed.searchParams.set(key, value);
    }
  }

  return parsed.toString();
}

export function buildHttpTemplateRequest(data: {
  channel: HttpTemplateChannel;
  config: JSONObject | undefined;
  secrets: JSONObject | undefined;
  vars: HttpTemplateVariables;
}): BuiltHttpTemplateRequest {
  const config: JSONObject = data.config || {};
  const secrets: JSONObject = data.secrets || {};

  const preset: HttpTemplatePresetKind = normalizeHttpTemplatePreset(
    readString(config, "preset"),
  );
  const providerLabel: string =
    preset === "smseagle"
      ? "SMSEagle"
      : preset === "teltonika"
        ? "Teltonika"
        : "HTTP Template";

  const rawUrl: string = readString(config, "url");
  const rawCallUrl: string = readString(config, "callUrl");
  const resolvedUrlTemplate: string = resolveEndpointUrl({
    preset,
    channel: data.channel,
    url: rawUrl,
    callUrl: rawCallUrl,
  });

  // Support both CallAndSmsProviderConfig keys (authUsername/authPassword) and UI form keys (username/password).
  const username: string = readString(config, "authUsername", "username");
  const password: string = readRawString(secrets, "authPassword", "password");
  const authToken: string = readRawString(secrets, "authToken");
  const authHeaderName: string = readString(config, "authHeaderName");

  const vars: HttpTemplateVariables = {
    ...data.vars,
    username,
    password,
    authToken,
  };

  const explicitMethod: string = readString(config, "method").toUpperCase();

  if (
    explicitMethod &&
    !(VALID_HTTP_TEMPLATE_METHODS as ReadonlyArray<string>).includes(
      explicitMethod,
    )
  ) {
    throw new BadDataException(
      `${providerLabel}: HTTP Method must be POST, GET, or PUT.`,
    ).asUserError();
  }

  const isTeltonikaCgi: boolean =
    preset === "teltonika" &&
    (resolvedUrlTemplate.includes(TELTONIKA_CGI_SMS_PATH) ||
      (explicitMethod === "GET" &&
        !readRawString(config, "bodyTemplate", "callBodyTemplate")));

  const method: HttpTemplateMethod = explicitMethod
    ? (explicitMethod as HttpTemplateMethod)
    : isTeltonikaCgi
      ? "GET"
      : "POST";

  const explicitAuthType: string = readString(config, "authType");
  const tokenAuthMode: string = readString(config, "tokenAuthMode") || "none";
  const usesTokenExchange: boolean =
    tokenAuthMode === "oauth2-client-credentials" ||
    tokenAuthMode === "custom-login";

  if (
    explicitAuthType &&
    !(VALID_HTTP_TEMPLATE_AUTH_TYPES as ReadonlyArray<string>).includes(
      explicitAuthType,
    )
  ) {
    throw new BadDataException(
      `${providerLabel}: Auth Type must be None, Bearer, Basic, or CustomHeader.`,
    ).asUserError();
  }

  let effectiveAuthType: HttpTemplateAuthType;
  let effectiveAuthHeaderName: string = authHeaderName;

  if (explicitAuthType) {
    effectiveAuthType = explicitAuthType as HttpTemplateAuthType;
  } else if (usesTokenExchange) {
    /*
     * When token exchange is enabled and no static authType is explicitly set,
     * username/password authenticate to the token endpoint rather than attaching
     * a static Basic header to the SMS/Call endpoint.
     */
    effectiveAuthType = "None";
  } else if (preset === "smseagle") {
    if (authToken) {
      effectiveAuthType = "CustomHeader";
      effectiveAuthHeaderName = effectiveAuthHeaderName || "access-token";
    } else if (username && password) {
      effectiveAuthType = "Basic";
    } else {
      effectiveAuthType = "None";
    }
  } else if (isTeltonikaCgi) {
    effectiveAuthType = "None";
  } else if (authHeaderName && authToken) {
    effectiveAuthType = "CustomHeader";
  } else if (authToken) {
    effectiveAuthType = "Bearer";
  } else if (username && password) {
    effectiveAuthType = "Basic";
  } else {
    effectiveAuthType = "None";
  }

  const headers: Record<string, string> = {};

  switch (effectiveAuthType) {
    case "Bearer": {
      if (!authToken) {
        throw new BadDataException(
          `${providerLabel}: Bearer Token is required when Auth Type is Bearer.`,
        ).asUserError();
      }
      headers["Authorization"] = `Bearer ${authToken}`;
      break;
    }
    case "Basic": {
      if (!username || !password) {
        throw new BadDataException(
          `${providerLabel}: Username and Password are required when Auth Type is Basic.`,
        ).asUserError();
      }
      const basicEncoded: string = Buffer.from(
        `${username}:${password}`,
        "utf8",
      ).toString("base64");
      headers["Authorization"] = `Basic ${basicEncoded}`;
      break;
    }
    case "CustomHeader": {
      const headerName: string = effectiveAuthHeaderName;

      if (!headerName || !authToken) {
        throw new BadDataException(
          `${providerLabel}: Header Name and Token are required when Auth Type is CustomHeader.`,
        ).asUserError();
      }

      if (!HEADER_NAME_PATTERN.test(headerName)) {
        throw new BadDataException(
          `${providerLabel}: Invalid authentication header name "${headerName}".`,
        ).asUserError();
      }

      headers[headerName] = authToken;
      break;
    }
    case "None":
    default:
      break;
  }

  const customHeaders: Record<string, string> = readCustomHeaders(config);

  for (const [headerName, headerTemplate] of Object.entries(customHeaders)) {
    headers[headerName] = renderHeaderValue(headerTemplate, vars);
  }

  // Render URL placeholders with RFC 3986 query escaping.
  let finalUrl: string = renderTemplate(resolvedUrlTemplate, vars, "query");

  if (isTeltonikaCgi) {
    const cgiParams: Array<[string, string]> = [];

    if (username) {
      cgiParams.push(["username", username]);
    }

    if (password) {
      cgiParams.push(["password", password]);
    }

    cgiParams.push(["number", vars.to]);
    cgiParams.push(["text", vars.message]);
    finalUrl = appendQueryParams(finalUrl, cgiParams);
  }

  let body: string | undefined = undefined;

  if (method !== "GET") {
    const explicitContentType: string = readString(config, "contentType");
    const contentType: string = explicitContentType || "application/json";
    const hasContentTypeHeader: boolean = Object.keys(headers).some(
      (k: string): boolean => {
        return k.toLowerCase() === "content-type";
      },
    );

    if (!hasContentTypeHeader) {
      headers["Content-Type"] = contentType;
    }

    const explicitTemplate: string =
      data.channel === "call"
        ? readRawString(config, "callBodyTemplate", "bodyTemplate")
        : readRawString(config, "bodyTemplate");

    let templateToRender: string = explicitTemplate;

    if (!templateToRender) {
      if (preset === "smseagle") {
        templateToRender = SMSEAGLE_DEFAULT_BODY;
      } else if (preset === "teltonika") {
        templateToRender = TELTONIKA_DEFAULT_BODY;
      } else {
        const modeForDefault: HttpTemplateEscapeMode =
          inferEscapeModeFromContentType(contentType);

        if (modeForDefault === "form") {
          templateToRender = CUSTOM_DEFAULT_FORM_BODY;
        } else if (modeForDefault === "raw") {
          templateToRender = CUSTOM_DEFAULT_TEXT_BODY;
        } else {
          templateToRender = CUSTOM_DEFAULT_JSON_BODY;
        }
      }
    }

    const escapeMode: HttpTemplateEscapeMode =
      inferEscapeModeFromContentType(contentType);
    body = renderTemplate(templateToRender, vars, escapeMode);
  } else {
    // For GET requests, if a query bodyTemplate was supplied and URL has no placeholders, append rendered query string.
    const explicitQueryTemplate: string =
      data.channel === "call"
        ? readRawString(config, "callBodyTemplate", "bodyTemplate")
        : readRawString(config, "bodyTemplate");

    if (explicitQueryTemplate && !isTeltonikaCgi) {
      const renderedQuery: string = renderTemplate(
        explicitQueryTemplate,
        vars,
        "query",
      ).replace(/^\?/, "");

      if (renderedQuery) {
        const separator: string = finalUrl.includes("?") ? "&" : "?";
        finalUrl = `${finalUrl}${separator}${renderedQuery}`;
      }
    }
  }

  // Support customCaPem in either secrets or config (UI editor stores PEM in providerConfig).
  const customCaPem: string =
    readRawString(secrets, "customCaPem") ||
    readRawString(config, "customCaPem");
  const rejectUnauthorized: boolean | undefined = readBoolean(
    config,
    "rejectUnauthorized",
  );

  let tls:
    | { ca?: string | undefined; rejectUnauthorized?: boolean | undefined }
    | undefined = undefined;

  if (customCaPem || rejectUnauthorized !== undefined) {
    tls = {};

    if (customCaPem) {
      tls.ca = customCaPem;
    }

    if (rejectUnauthorized !== undefined) {
      tls.rejectUnauthorized = rejectUnauthorized;
    }
  }

  const fromStr: string = readString(config, "fromNumber");
  let fromNumber: Phone | undefined = undefined;

  if (fromStr) {
    try {
      fromNumber = new Phone(fromStr);
    } catch {
      fromNumber = undefined;
    }
  }

  const timeoutMs: number | undefined = readNumber(config, "timeoutMs");
  const explicitResponseIdPath: string = readString(
    config,
    "responseIdJsonPath",
  );
  const responseIdJsonPath: string | undefined = explicitResponseIdPath
    ? explicitResponseIdPath
    : preset === "smseagle"
      ? "0.id"
      : preset === "teltonika"
        ? "data.sms_id"
        : undefined;
  const successBodyPattern: string | undefined =
    readString(config, "successBodyPattern") || undefined;

  const secretsToScrub: Array<string> = [];
  const oauth2ClientSecret: string = readRawString(
    secrets,
    "oauth2ClientSecret",
  );

  if (authToken) {
    secretsToScrub.push(authToken);
  }

  if (password) {
    secretsToScrub.push(password);
  }

  if (oauth2ClientSecret) {
    secretsToScrub.push(oauth2ClientSecret);
  }

  if (username && password) {
    secretsToScrub.push(
      Buffer.from(`${username}:${password}`, "utf8").toString("base64"),
    );
  }

  return {
    providerLabel,
    preset,
    url: finalUrl,
    method,
    headers,
    body,
    timeoutMs,
    tls,
    responseIdJsonPath,
    successBodyPattern,
    fromNumber,
    secretsToScrub,
  };
}
