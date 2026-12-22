type LogLevelName = "DEBUG" | "INFO" | "WARN" | "ERROR" | "OFF";
type LogFormatName = "text" | "json";

const LOG_LEVEL_RANK: Record<LogLevelName, number> = {
  DEBUG: 10,
  INFO: 20,
  WARN: 30,
  ERROR: 40,
  OFF: 50,
};

function parseLogLevel(raw: string | undefined): LogLevelName {
  const normalized: string = (raw || "").trim().toUpperCase();

  if (
    normalized === "DEBUG" ||
    normalized === "INFO" ||
    normalized === "WARN" ||
    normalized === "ERROR" ||
    normalized === "OFF"
  ) {
    return normalized;
  }

  return "INFO";
}

function parseLogFormat(raw: string | undefined): LogFormatName {
  return (raw || "").trim().toLowerCase() === "json" ? "json" : "text";
}

function formatMessage(body: unknown): string {
  if (typeof body === "string") {
    return body;
  }

  if (body instanceof Error) {
    return body.stack || `${body.name}: ${body.message}`;
  }

  try {
    const serialized: string | undefined = JSON.stringify(body);
    return serialized === undefined ? String(body) : serialized;
  } catch {
    return String(body);
  }
}

export function formatPlainLogLine(level: string, message: string): string {
  const time: string = new Date().toISOString();
  const format: LogFormatName = parseLogFormat(process.env["LOG_FORMAT"]);

  if (format === "json") {
    return JSON.stringify({ time, level, message });
  }

  return `${time} [${level}] ${message}`;
}

export default class logger {
  private static isEnabled(level: LogLevelName): boolean {
    const configured: LogLevelName = parseLogLevel(process.env["LOG_LEVEL"]);

    if (configured === "OFF") {
      return false;
    }

    return LOG_LEVEL_RANK[level] >= LOG_LEVEL_RANK[configured];
  }

  public static debug(message: unknown): void {
    if (!this.isEnabled("DEBUG")) {
      return;
    }

    // eslint-disable-next-line no-console
    console.debug(formatPlainLogLine("DEBUG", formatMessage(message)));
  }

  public static info(message: unknown): void {
    if (!this.isEnabled("INFO")) {
      return;
    }

    // eslint-disable-next-line no-console
    console.info(formatPlainLogLine("INFO", formatMessage(message)));
  }

  public static warn(message: unknown): void {
    if (!this.isEnabled("WARN")) {
      return;
    }

    // eslint-disable-next-line no-console
    console.warn(formatPlainLogLine("WARN", formatMessage(message)));
  }

  public static error(message: unknown): void {
    if (!this.isEnabled("ERROR")) {
      return;
    }

    // eslint-disable-next-line no-console
    console.error(formatPlainLogLine("ERROR", formatMessage(message)));
  }
}
