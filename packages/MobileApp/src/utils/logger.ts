/* eslint-disable no-console */

const SENSITIVE_KEY_PATTERN: RegExp =
  /^(?:authorization|cookie|set-cookie|x-sso-tokens|x-global-sso-token|token|accesstoken|refreshtoken|password|secret|apikey|api_key)$/i;

function sanitizeUrlPath(rawUrl: unknown): string | undefined {
  if (typeof rawUrl !== "string" || !rawUrl.trim()) {
    return undefined;
  }
  const withoutQuery: string = rawUrl.split("?")[0]?.split("#")[0] || "";
  try {
    const parsed: URL = new URL(withoutQuery);
    return `${parsed.origin}${parsed.pathname}`;
  } catch {
    return withoutQuery;
  }
}

export function sanitizeLogArg(value: unknown, depth: number = 0): unknown {
  if (
    value === null ||
    value === undefined ||
    typeof value === "string" ||
    typeof value === "number" ||
    typeof value === "boolean"
  ) {
    return value;
  }

  if (depth >= 4) {
    return "[Redacted]";
  }

  if (value instanceof Error || isAxiosLikeError(value)) {
    const err: Record<string, unknown> = value as Record<string, unknown>;
    const config: Record<string, unknown> | undefined =
      err["config"] && typeof err["config"] === "object"
        ? (err["config"] as Record<string, unknown>)
        : undefined;
    const response: Record<string, unknown> | undefined =
      err["response"] && typeof err["response"] === "object"
        ? (err["response"] as Record<string, unknown>)
        : undefined;
    const summary: Record<string, unknown> = {
      name: typeof err["name"] === "string" ? err["name"] : "Error",
      message: typeof err["message"] === "string" ? err["message"] : "",
    };
    if (typeof err["code"] === "string") {
      summary["code"] = err["code"];
    }
    if (typeof response?.["status"] === "number") {
      summary["status"] = response["status"];
    }
    if (typeof config?.["method"] === "string") {
      summary["method"] = config["method"].toUpperCase();
    }
    const urlPath: string | undefined = sanitizeUrlPath(config?.["url"]);
    if (urlPath) {
      summary["url"] = urlPath;
    }
    return summary;
  }

  if (Array.isArray(value)) {
    return value.map((item: unknown): unknown => {
      return sanitizeLogArg(item, depth + 1);
    });
  }

  if (typeof value === "object") {
    const out: Record<string, unknown> = {};
    for (const [key, entry] of Object.entries(
      value as Record<string, unknown>,
    )) {
      if (SENSITIVE_KEY_PATTERN.test(key)) {
        out[key] = "[REDACTED]";
      } else {
        out[key] = sanitizeLogArg(entry, depth + 1);
      }
    }
    return out;
  }

  return String(value);
}

function isAxiosLikeError(value: unknown): boolean {
  if (!value || typeof value !== "object") {
    return false;
  }
  const candidate: Record<string, unknown> = value as Record<string, unknown>;
  return (
    candidate["isAxiosError"] === true ||
    ("config" in candidate &&
      ("response" in candidate || "request" in candidate))
  );
}

function sanitizeArgs(args: Array<unknown>): Array<unknown> {
  return args.map((arg: unknown): unknown => {
    return sanitizeLogArg(arg);
  });
}

const logger: {
  info: (...args: unknown[]) => void;
  warn: (...args: unknown[]) => void;
  error: (...args: unknown[]) => void;
} = {
  info: (...args: unknown[]): void => {
    console.info(...sanitizeArgs(args));
  },
  warn: (...args: unknown[]): void => {
    console.warn(...sanitizeArgs(args));
  },
  error: (...args: unknown[]): void => {
    console.error(...sanitizeArgs(args));
  },
};

export default logger;
