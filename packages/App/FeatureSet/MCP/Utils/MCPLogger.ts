/**
 * MCP Logger - A logger specifically designed for MCP servers
 * All logs are directed to stderr to avoid interfering with the JSON-RPC protocol on stdout
 */

import ConfigLogLevel from "Common/Server/Types/ConfigLogLevel";
import logger from "Common/Server/Utils/Logger";
import { JSONObject } from "Common/Types/JSON";
import Exception from "Common/Types/Exception/Exception";
import {
  REDACTED,
  redactLogString,
  redactLogValue,
} from "Common/Server/Utils/LogRedaction";
import Telemetry, { SeverityNumber } from "Common/Server/Utils/Telemetry";
import TelemetryContext from "Common/Server/Utils/Telemetry/TelemetryContext";

export type LogBody = string | JSONObject | Exception | Error | unknown;

export default class MCPLogger {
  private static emitOtlp(
    severityNumber: SeverityNumber,
    severityText: string,
    serializedBody: string,
  ): void {
    try {
      if (
        typeof Telemetry.isLogExportEnabled === "function" &&
        Telemetry.isLogExportEnabled()
      ) {
        const otelLogger: ReturnType<typeof Telemetry.getLogger> =
          Telemetry.getLogger();
        if (otelLogger) {
          otelLogger.emit({
            severityNumber,
            severityText,
            body: serializedBody,
            attributes: {
              ...TelemetryContext.getAttributes(),
              "oneuptime.component": "mcp",
            },
          });
        }
      }
    } catch {
      // OTLP log export must never disrupt MCP stderr logging.
    }
  }

  /*
   * The server logger's level: LOG_LEVEL, or the app's level while a master
   * admin has raised it in OneUptime Health > Diagnostic Logs (#12835).
   */
  public static getLogLevel(): ConfigLogLevel {
    return logger.getLogLevel();
  }

  /*
   * stderr is a log sink like any other, so this mirrors
   * Common/Server/Utils/Logger: every body is redacted before it is written.
   */
  public static serializeLogBody(body: LogBody): string {
    try {
      if (typeof body === "string") {
        return redactLogString(body);
      } else if (body instanceof Exception || body instanceof Error) {
        return redactLogString(body.message);
      }

      const serialized: string | undefined = JSON.stringify(
        redactLogValue(body),
      );

      return serialized === undefined ? "" : serialized;
    } catch {
      return REDACTED;
    }
  }

  public static info(message: LogBody): void {
    const logLevel: ConfigLogLevel = this.getLogLevel();

    if (logLevel === ConfigLogLevel.DEBUG || logLevel === ConfigLogLevel.INFO) {
      const serialized: string = this.serializeLogBody(message);
      // Use stderr instead of stdout for MCP compatibility
      process.stderr.write(`[INFO] ${serialized}\n`);
      this.emitOtlp(SeverityNumber.INFO, "INFO", serialized);
    }
  }

  public static error(message: LogBody): void {
    const logLevel: ConfigLogLevel = this.getLogLevel();

    if (
      logLevel === ConfigLogLevel.DEBUG ||
      logLevel === ConfigLogLevel.INFO ||
      logLevel === ConfigLogLevel.WARN ||
      logLevel === ConfigLogLevel.ERROR
    ) {
      const serialized: string = this.serializeLogBody(message);
      // Use stderr for error messages
      process.stderr.write(`[ERROR] ${serialized}\n`);
      this.emitOtlp(SeverityNumber.ERROR, "ERROR", serialized);
    }
  }

  public static warn(message: LogBody): void {
    const logLevel: ConfigLogLevel = this.getLogLevel();

    if (
      logLevel === ConfigLogLevel.DEBUG ||
      logLevel === ConfigLogLevel.INFO ||
      logLevel === ConfigLogLevel.WARN
    ) {
      const serialized: string = this.serializeLogBody(message);
      // Use stderr for warning messages
      process.stderr.write(`[WARN] ${serialized}\n`);
      this.emitOtlp(SeverityNumber.WARN, "WARN", serialized);
    }
  }

  public static debug(message: LogBody): void {
    const logLevel: ConfigLogLevel = this.getLogLevel();

    if (logLevel === ConfigLogLevel.DEBUG) {
      const serialized: string = this.serializeLogBody(message);
      // Use stderr for debug messages
      process.stderr.write(`[DEBUG] ${serialized}\n`);
      this.emitOtlp(SeverityNumber.DEBUG, "DEBUG", serialized);
    }
  }

  public static trace(message: LogBody): void {
    const logLevel: ConfigLogLevel = this.getLogLevel();

    if (logLevel === ConfigLogLevel.DEBUG) {
      const serialized: string = this.serializeLogBody(message);
      // Use stderr for trace messages
      process.stderr.write(`[TRACE] ${serialized}\n`);
      this.emitOtlp(SeverityNumber.TRACE, "TRACE", serialized);
    }
  }
}
