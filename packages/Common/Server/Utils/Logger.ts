import { LogFormat, LogLevel } from "../EnvironmentConfig";
import OneUptimeTelemetry, {
  TelemetryCounter,
  TelemetryLogger,
} from "./Telemetry";
import TelemetryContext from "./Telemetry/TelemetryContext";
import ErrorClassResolver from "./Telemetry/ErrorClassResolver";
import ErrorClass, {
  isNonActionableErrorClass,
} from "../../Types/Telemetry/ErrorClass";
import { ERROR_CLASS_ATTRIBUTE_KEY } from "../../Types/Telemetry/UnitOfWork";
import { SeverityNumber } from "@opentelemetry/api-logs";
import Exception from "../../Types/Exception/Exception";
import { JSONObject } from "../../Types/JSON";
import ConfigLogLevel, {
  isConfigLogLevelEnabled,
  moreVerboseConfigLogLevel,
  parseConfigLogLevel,
} from "../Types/ConfigLogLevel";
import ConfigLogFormat, {
  parseConfigLogFormat,
} from "../Types/ConfigLogFormat";
import { formatLogLine } from "./LogLine";
import { toErrorReference } from "../../Types/Exception/UnexplainedError";
import {
  REDACTED,
  isSensitiveLogKey,
  redactLogString,
  redactLogValue,
} from "./LogRedaction";
import LogSecretValues from "./LogSecretValues";

export type LogBody = string | JSONObject | Exception | Error | unknown;

export interface RecentLogEntry {
  time: string;
  level: string;
  message: string;
  /*
   * The reference of the request the line was written in (#12829), the one
   * an error message shows: only when it was written in one.
   */
  reference?: string | undefined;
  /*
   * The stack of an Error the line logged, redacted as its message is
   * (#12827): only when it logged one.
   */
  stack?: string | undefined;
}

/*
 * Told of each line the recent logs keep, as they keep it (#12827): how
 * OneUptime Health > Diagnostic Logs hears of every process's warnings and
 * errors (Fleet/FleetLogStream). It must return at once and never log.
 */
export type RecentLogListener = (entry: RecentLogEntry) => void;

export interface LogAttributes {
  userId?: string | undefined;
  projectId?: string | undefined;
  requestId?: string | undefined;
  [key: string]: string | number | boolean | undefined;
}

/**
 * Attach to a `logger.error` call whose condition was caused OUTSIDE this
 * codebase: a tenant's endpoint being down, their credentials being wrong,
 * their webhook returning 500, their script throwing, their quota being
 * exhausted. Detecting those is the product working correctly, so they are
 * logged at WARN severity and never become an Issue.
 *
 *   logger.error(`Monitor ping failed: ${err}`, EXTERNAL_FAULT);
 *
 * Use it only where the condition is unambiguously external. A genuine
 * OneUptime defect that happens to surface through a stamped site would be
 * demoted with it — so keep the stamp tight around the single external call,
 * never around a whole function body.
 */
export const EXTERNAL_FAULT: LogAttributes = {
  [ERROR_CLASS_ATTRIBUTE_KEY]: ErrorClass.UserError,
};

// The attribute OPERATOR_NOTICE sets. A switch: it is never written to a sink.
export const OPERATOR_NOTICE_ATTRIBUTE_KEY: string = "oneuptime.log.notice";

/**
 * Attach to a line an operator must see whatever LOG_LEVEL says, at the
 * level it is logged at: a crash of the process, a migration's progress, a
 * refused callback the docs tell operators to look for.
 *
 *   logger.info(`Applying schema migration ${name} (3 of 12)`, OPERATOR_NOTICE);
 *
 * Only LOG_LEVEL=OFF silences such a line. Docker Compose ran at ERROR for
 * years, and a line meant for the operator that logger.info or logger.warn
 * wrote there was printed nowhere. Use it for lines that are few by nature
 * or limited in number by their caller: it is no way around LOG_LEVEL for
 * the ordinary flow of a busy server.
 */
export const OPERATOR_NOTICE: LogAttributes = {
  [OPERATOR_NOTICE_ATTRIBUTE_KEY]: true,
};

const isOperatorNotice: (attributes?: LogAttributes) => boolean = (
  attributes?: LogAttributes,
): boolean => {
  try {
    return attributes?.[OPERATOR_NOTICE_ATTRIBUTE_KEY] === true;
  } catch {
    return false;
  }
};

/*
 * The level this process was started with, read once: EnvironmentConfig
 * accepts LOG_LEVEL in any case already, and this is the last guard. A
 * value that names no level logs at INFO, never as if OFF had been chosen
 * (#12873): that turned off every line, crashes included.
 */
const CONFIGURED_LOG_LEVEL: ConfigLogLevel =
  parseConfigLogLevel(LogLevel) || ConfigLogLevel.INFO;

/*
 * The shape of the lines this process prints (#12829), read once: text, the
 * default, or json when LOG_FORMAT says so. EnvironmentConfig reads it in
 * any case already, and this is the last guard.
 */
const CONFIGURED_LOG_FORMAT: ConfigLogFormat =
  parseConfigLogFormat(LogFormat) || ConfigLogFormat.TEXT;

/*
 * A level raised for a while in OneUptime Health > Diagnostic Logs (#12835,
 * RaisedLogLevel.ts): logged at until `untilMs`, and LOG_LEVEL again from
 * then on, whether or not anything clears it.
 */
export interface LogLevelOverride {
  level: ConfigLogLevel;
  untilMs: number;
}

export interface RequestLike {
  requestId?: string;
  tenantId?: { toString(): string };
  userAuthorization?: { userId?: { toString(): string } };
}

export function getLogAttributesFromRequest(
  req?: RequestLike | null,
): LogAttributes {
  if (!req) {
    return {};
  }

  try {
    const attributes: LogAttributes = {};

    if (req.requestId) {
      attributes.requestId = req.requestId;
    }

    if (req.tenantId) {
      attributes.projectId = req.tenantId.toString();
    }

    if (req.userAuthorization?.userId) {
      attributes.userId = req.userAuthorization.userId.toString();
    }

    return attributes;
  } catch {
    return {};
  }
}

export default class logger {
  /*
   * In-memory ring buffer of the most recent log lines this process emitted.
   * The app writes logs to stdout only (no on-disk file), so this is the one
   * way the master-admin support bundle / health dashboard can surface this
   * instance's own recent logs for debugging — there is no path to the
   * container's stdout or to other containers' logs from inside the process.
   */
  private static recentLogs: Array<RecentLogEntry> = [];
  private static readonly maxRecentLogs: number = 1000;
  private static readonly recentLogTrimSlack: number = 256;
  private static readonly maxRecentLogMessageLength: number = 4000;
  private static readonly maxRecentLogStackLength: number = 8000;
  // How much of a stack an ERROR record's exception.stacktrace carries.
  private static readonly maxExceptionStackLength: number = 8000;
  private static logCountCounter: TelemetryCounter | null = null;
  // How many lines the recent logs have kept since this process started.
  private static recordedCount: number = 0;
  // Told of each line the recent logs keep (#12827): one listener, or none.
  private static recentLogListener: RecentLogListener | null = null;
  // Set while the listener runs, so a line it logged is not handed back to it.
  private static isTellingListener: boolean = false;

  private static severityTextFor(severityNumber: SeverityNumber): string {
    if (severityNumber >= SeverityNumber.FATAL) {
      return "FATAL";
    }
    if (severityNumber >= SeverityNumber.ERROR) {
      return "ERROR";
    }
    if (severityNumber >= SeverityNumber.WARN) {
      return "WARN";
    }
    if (severityNumber >= SeverityNumber.INFO) {
      return "INFO";
    }
    if (severityNumber >= SeverityNumber.DEBUG) {
      return "DEBUG";
    }
    return "TRACE";
  }

  private static incrementLogCounter(severityText: string): void {
    try {
      if (
        typeof OneUptimeTelemetry.isMetricsEnabled !== "function" ||
        !OneUptimeTelemetry.isMetricsEnabled()
      ) {
        return;
      }

      if (!this.logCountCounter) {
        this.logCountCounter = OneUptimeTelemetry.getCounter({
          name: "oneuptime.log.count",
          description:
            "Number of log records emitted by this service, partitioned by severity.",
          unit: "1",
        });
      }

      this.logCountCounter.add(1, {
        severity: severityText.toLowerCase(),
      });
    } catch {
      // Metrics must never break logging.
    }
  }

  /*
   * `body` has already been through redactBody -- see the level methods.
   * `time` is the one the line printed for it carries, and `attributes`
   * those its line gets: the request's reference is kept from them.
   */
  private static record(
    level: string,
    body: LogBody,
    time: string = new Date().toISOString(),
    attributes?: LogAttributes | undefined,
  ): string | undefined {
    try {
      const message: string = this.serializeRedactedBody(body);
      const entry: RecentLogEntry = {
        time: time,
        level: level,
        message:
          message.length > this.maxRecentLogMessageLength
            ? `${message.substring(0, this.maxRecentLogMessageLength)}… (truncated)`
            : message,
      };
      const reference: string | null = this.referenceOf(attributes);
      const stack: string | null = this.stackOf(body);

      if (reference) {
        entry.reference = reference;
      }

      if (stack) {
        entry.stack = stack;
      }

      this.recentLogs.push(entry);
      this.recordedCount++;

      /*
       * Trim in batches rather than on every push so this stays O(1) amortised
       * on the logging hot path: only re-slice once we have grown past a soft
       * ceiling above the target size.
       */
      if (
        this.recentLogs.length >
        this.maxRecentLogs + this.recentLogTrimSlack
      ) {
        this.recentLogs = this.recentLogs.slice(-this.maxRecentLogs);
      }

      this.tellListener(entry);

      return message;
    } catch {
      // Never let log capture break the app.
      return undefined;
    }
  }

  /*
   * The reference of the request a line is written in (#12829): from its
   * attributes, else the request this code runs in. Null outside one.
   */
  private static referenceOf(attributes?: LogAttributes): string | null {
    try {
      const requestId: unknown =
        attributes?.requestId || TelemetryContext.getAttributes()["requestId"];

      return typeof requestId === "string" ? toErrorReference(requestId) : null;
    } catch {
      return null;
    }
  }

  /*
   * The stack of an Error a line logged, cut to its most: null for none.
   * An Error with fields of its own (an Exception's code, a driver's
   * parameters) reaches here as the plain copy redactLogValue made of it,
   * its redacted stack among its fields.
   */
  private static stackOf(body: LogBody): string | null {
    const stack: string | null = this.redactedStackOf(body);

    if (!stack) {
      return null;
    }

    return stack.length > this.maxRecentLogStackLength
      ? `${stack.substring(0, this.maxRecentLogStackLength)}… (truncated)`
      : stack;
  }

  // The stack a redacted body holds, whole: an Error's or its copy's.
  private static redactedStackOf(body: LogBody): string | null {
    let stack: unknown = null;

    if (body instanceof Error) {
      stack = body.stack;
    } else if (body && typeof body === "object" && !Array.isArray(body)) {
      const copy: Record<string, unknown> = body as Record<string, unknown>;

      if (typeof copy["name"] === "string") {
        stack = copy["stack"];
      }
    }

    return typeof stack === "string" && stack ? stack : null;
  }

  /*
   * The exception attributes of an ERROR line that logged an Error: its
   * type and its stack, unless the caller gave them. None for a line that
   * logged no Error.
   *
   * Redaction rarely hands the sinks the Error itself (#13045). An Error
   * with fields of its own - every OneUptime Exception carries its code, a
   * driver's error its parameters - becomes a plain copy, and one whose
   * message or stack held a secret becomes the text of its redacted stack.
   * So the type is read from the Error that was logged, as only it knows
   * its class, and the stack from what redaction made of it, never from the
   * Error itself.
   */
  private static exceptionDetailsOf(
    logged: LogBody,
    body: LogBody,
    attributes?: LogAttributes,
  ): LogAttributes {
    const details: LogAttributes = {};

    try {
      if (!(logged instanceof Error)) {
        return details;
      }

      if (!attributes?.["exception.type"]) {
        details["exception.type"] = this.exceptionTypeOf(logged);
      }

      const stack: string | null =
        typeof body === "string" ? body : this.redactedStackOf(body);

      if (
        stack &&
        stack !== REDACTED &&
        !attributes?.["exception.stacktrace"]
      ) {
        details["exception.stacktrace"] =
          stack.length > this.maxExceptionStackLength
            ? stack.substring(0, this.maxExceptionStackLength)
            : stack;
      }
    } catch {
      // An Error that cannot be read is still logged, without these.
    }

    return details;
  }

  /*
   * The class of an Error: its own name, or its constructor's when its
   * name is the "Error" every OneUptime Exception inherits.
   */
  private static exceptionTypeOf(error: Error): string {
    try {
      const name: unknown = error.name;

      if (typeof name === "string" && name && name !== "Error") {
        return name;
      }

      const constructorName: unknown = error.constructor?.name;

      if (typeof constructorName === "string" && constructorName) {
        return constructorName;
      }
    } catch {
      // Read as a plain Error below.
    }

    return "Error";
  }

  private static tellListener(entry: RecentLogEntry): void {
    const listener: RecentLogListener | null = this.recentLogListener;

    if (!listener || this.isTellingListener) {
      return;
    }

    this.isTellingListener = true;

    try {
      listener(entry);
    } catch {
      // A listener that throws never breaks logging.
    } finally {
      this.isTellingListener = false;
    }
  }

  /*
   * Tell `listener` of each line the recent logs keep from now on, or no
   * one for null (#12827). One listener at a time: a new one replaces it.
   */
  public static setRecentLogListener(listener: RecentLogListener | null): void {
    this.recentLogListener = listener;
  }

  // Newest-last snapshot of the recent-log ring buffer (optionally the last N).
  public static getRecentLogs(limit?: number): Array<RecentLogEntry> {
    if (!limit || limit >= this.recentLogs.length) {
      return [...this.recentLogs];
    }

    return this.recentLogs.slice(this.recentLogs.length - limit);
  }

  // How many lines the recent logs have kept since this process started.
  public static getRecordedCount(): number {
    return this.recordedCount;
  }

  /*
   * The lines kept after the first `count` (a getRecordedCount() read
   * earlier), newest last: those the ring still holds. A probe's and the
   * Runner's check-in send what they logged since their last one (#12827).
   */
  public static getRecentLogsSince(count: number): Array<RecentLogEntry> {
    const since: number = Math.max(0, this.recordedCount - Math.max(0, count));

    if (since === 0) {
      return [];
    }

    return this.getRecentLogs(since);
  }

  // A raised level and when it ends (#12835): null for none.
  private static levelOverride: LogLevelOverride | null = null;

  // The level this process was started with: LOG_LEVEL's.
  public static getConfiguredLogLevel(): ConfigLogLevel {
    return CONFIGURED_LOG_LEVEL;
  }

  /*
   * Log at `override.level` until `override.untilMs` (#12835), or at
   * LOG_LEVEL again for null. A raise only ever adds lines: never less than
   * LOG_LEVEL logs, and LOG_LEVEL=OFF still prints nothing.
   */
  public static setLogLevelOverride(override: LogLevelOverride | null): void {
    this.levelOverride = override;
  }

  /*
   * The level this process logs at: LOG_LEVEL's, or a raised one while it
   * lasts. Read for every line, so it costs a clock read at most - the raise
   * itself is read elsewhere, every few seconds.
   */
  public static getLogLevel(): ConfigLogLevel {
    const configured: ConfigLogLevel = this.getConfiguredLogLevel();
    const override: LogLevelOverride | null = this.levelOverride;

    if (
      !override ||
      configured === ConfigLogLevel.OFF ||
      Date.now() >= override.untilMs
    ) {
      return configured;
    }

    return moreVerboseConfigLogLevel(configured, override.level);
  }

  // The shape of the lines this process prints: LOG_FORMAT's.
  public static getLogFormat(): ConfigLogFormat {
    return CONFIGURED_LOG_FORMAT;
  }

  /*
   * The line a record is printed as (#12829), in LOG_FORMAT (LogLine.ts):
   * the time, the level and, inside a request, its reference before the
   * body, or one JSON object. `body` has been through redactBody, and
   * `serialized` is what record() kept of it, so neither is redacted or
   * serialized again. `attributes` are those OpenTelemetry's record gets: a
   * JSON line carries them, redacted the same way.
   */
  private static lineOf(data: {
    level: string;
    time: string;
    body: LogBody;
    serialized: string | undefined;
    attributes?: LogAttributes | undefined;
  }): string {
    try {
      const ambient: Record<string, string | number | boolean> =
        TelemetryContext.getAttributes();
      const requestId: unknown =
        data.attributes?.requestId || ambient["requestId"];
      const format: ConfigLogFormat = this.getLogFormat();
      const json: boolean = format === ConfigLogFormat.JSON;

      return formatLogLine(format, {
        time: data.time,
        level: data.level,
        body: data.body,
        message:
          data.serialized !== undefined
            ? data.serialized
            : this.serializeRedactedBody(data.body),
        reference:
          typeof requestId === "string" ? toErrorReference(requestId) : null,
        service: json ? OneUptimeTelemetry.serviceName : null,
        attributes: json
          ? this.sanitizeAttributes(ambient, data.attributes)
          : undefined,
      });
    } catch {
      // A line that could not be shaped is still printed, as it reads.
      return data.serialized !== undefined
        ? data.serialized
        : this.serializeRedactedBody(data.body);
    }
  }

  // Whether a line logged at `level` is written.
  public static isLevelEnabled(level: ConfigLogLevel): boolean {
    return isConfigLogLevelEnabled(this.getLogLevel(), level);
  }

  /*
   * Whether a line logged at `level` with these attributes is written: when
   * its level is on, and, for an OPERATOR_NOTICE, at every level but OFF.
   */
  private static isWritten(
    level: ConfigLogLevel,
    attributes?: LogAttributes,
  ): boolean {
    if (this.isLevelEnabled(level)) {
      return true;
    }

    return (
      isOperatorNotice(attributes) && this.getLogLevel() !== ConfigLogLevel.OFF
    );
  }

  /*
   * Turns a body into a redacted copy, once, before it is handed to any sink.
   * Every level method calls this and then passes the RESULT to console, to
   * the recent-log buffer and to telemetry, so a log record is redacted a
   * single time no matter how many places it ends up in.
   *
   * Objects come back as plain redacted copies, so console keeps printing them
   * as objects rather than as a JSON string.
   *
   * Errors are special-cased: when nothing in the message or the stack needed
   * redacting -- the overwhelmingly common case -- the original Error is
   * returned untouched, so console still renders a real stack trace.
   *
   * While a probe runs a monitor's check, the values of the monitor secrets
   * filled into it are hidden too, in any form (LogSecretValues, #10875):
   * the logger cannot tell them by a field's name or a shape.
   */
  private static redactBody(body: LogBody): LogBody {
    return LogSecretValues.hideInBody(this.redactCredentials(body)) as LogBody;
  }

  // What a credential looks like, by the field that holds it or its shape.
  private static redactCredentials(body: LogBody): LogBody {
    try {
      if (typeof body === "string") {
        return redactLogString(body);
      }

      if (body instanceof Exception || body instanceof Error) {
        /*
         * Driver and HTTP errors often carry security-sensitive enumerable
         * fields (`parameters`, request config, headers) even when their
         * message and stack are harmless. Preserve the native Error fast path
         * only for errors with no extra fields; structured errors must pass
         * through the recursive key-aware redactor before any sink sees them.
         */
        if (Object.keys(body).length > 0) {
          return redactLogValue(body) as LogBody;
        }

        const originalStack: string = body.stack || "";
        const message: string = redactLogString(body.message);
        const stack: string = redactLogString(originalStack);

        if (message === body.message && stack === originalStack) {
          return body;
        }

        return stack || `${body.name}: ${message}`;
      }

      return redactLogValue(body) as LogBody;
    } catch {
      // Never pass on a body we could not prove was redacted.
      return REDACTED;
    }
  }

  // Serialization only. The body must already have been through redactBody.
  private static serializeRedactedBody(body: LogBody): string {
    try {
      if (typeof body === "string") {
        return body;
      } else if (body instanceof Exception || body instanceof Error) {
        return body.message;
      }

      /*
       * redactBody swept every string inside this copy already, so stringifying
       * it needs no second textual pass.
       */
      const serialized: string | undefined = JSON.stringify(body);

      return serialized === undefined ? "" : serialized;
    } catch {
      return REDACTED;
    }
  }

  /*
   * Redacts and serializes in one step, for callers outside the level methods
   * that hold a raw body.
   */
  public static serializeLogBody(body: LogBody): string {
    return this.serializeRedactedBody(this.redactBody(body));
  }

  private static sanitizeAttributes(
    ambient?: LogAttributes,
    explicit?: LogAttributes,
  ): Record<string, string | number | boolean> | undefined {
    if (!ambient && !explicit) {
      return undefined;
    }

    const sanitized: Record<string, string | number | boolean> = {};

    const copyFrom: (source?: LogAttributes) => void = (
      source?: LogAttributes,
    ): void => {
      if (!source) {
        return;
      }

      let keys: Array<string>;
      try {
        keys = Object.keys(source);
      } catch {
        return;
      }

      for (const key of keys) {
        // A switch for this logger, not a fact about the line.
        if (key === OPERATOR_NOTICE_ATTRIBUTE_KEY) {
          continue;
        }

        try {
          const value: string | number | boolean | undefined = source[key];

          if (value === undefined || value === null) {
            continue;
          }

          // Attributes are a log sink too, and they travel to telemetry verbatim.
          if (isSensitiveLogKey(key, value)) {
            sanitized[key] = REDACTED;
          } else if (typeof value === "string") {
            sanitized[key] = LogSecretValues.hideInText(redactLogString(value));
          } else {
            sanitized[key] = value;
          }
        } catch {
          // One unserializable attribute must not drop requestId/projectId/error.class.
          sanitized[key] = REDACTED;
        }
      }
    };

    copyFrom(ambient);
    copyFrom(explicit);

    return Object.keys(sanitized).length > 0 ? sanitized : undefined;
  }

  public static info(message: LogBody, attributes?: LogAttributes): void {
    if (this.isWritten(ConfigLogLevel.INFO, attributes)) {
      const body: LogBody = this.redactBody(message);
      const time: string = new Date().toISOString();
      const serialized: string | undefined = this.record(
        "INFO",
        body,
        time,
        attributes,
      );

      // eslint-disable-next-line no-console
      console.info(
        this.lineOf({ level: "INFO", time, body, serialized, attributes }),
      );

      this.emitRedacted(body, SeverityNumber.INFO, attributes, serialized);
    }
  }

  public static error(message: LogBody, attributes?: LogAttributes): void {
    if (this.isWritten(ConfigLogLevel.ERROR, attributes)) {
      const body: LogBody = this.redactBody(message);
      /*
       * An explicit `error.class` attribute is a site-level declaration and is
       * authoritative — it is how the probe, notification and worker call
       * sites that log a plain STRING (no Error object to carry a tag) declare
       * that a condition is the tenant's, not ours. See EXTERNAL_FAULT.
       */
      const errorClass: ErrorClass = ErrorClassResolver.resolve(
        message,
        attributes?.[ERROR_CLASS_ATTRIBUTE_KEY],
      );

      if (isNonActionableErrorClass(errorClass)) {
        /*
         * The platform correctly REFUSING a request is not an ERROR. This one
         * guard reaches every logger.error call site in the product. The two
         * choke points that answer a client - Response.sendErrorResponse
         * (~720 call sites answer 4xx directly and never throw) and the
         * Express error handler - no longer bring a client's 4xx here: they
         * log it at debug and count it by route, with a warn line a minute
         * (ClientRefusalLog, #10768), since it came from anyone. Nor does
         * the @CaptureSpan recorder bring a client's refusal thrown inside a
         * request, which that answer logs (#10797). What they still log here
         * is everything they do not take for a client's: every 5xx, a 4xx
         * whose Exception declares another class, and - from the recorder -
         * a class a site declared a client's outside any request.
         *
         * Deliberately NOT this.warn(): Logger.warn prints only at
         * DEBUG/INFO/WARN, and LOG_LEVEL=ERROR is what config.example.env
         * shipped until #12762 (Docker Compose installs made before then
         * keep it) and what OneUptime Cloud runs at, so routing through
         * warn() would delete the line from stdout there, and from the
         * OTLP export — and those lines are how an operator discovers a
         * tenant misconfiguration. Keep the ERROR-level gate; export at
         * WARN severity.
         *
         * Kept inside error() rather than added as a new Logger method
         * because a number of test suites mock the logger with `error` and no
         * `warn` sibling; a new method name would be undefined there.
         *
         * Free side effect worth knowing about: WARN (severityNumber 13) is
         * below LogExceptionExtractor's MIN_ERROR_SEVERITY_NUMBER (17), so
         * demoting also shuts off the log-derived exception path for these
         * records. That matters more than it looks — redactBody returns the
         * FULL STACK STRING whenever redaction fired, and that stack
         * otherwise parses straight into an Issue.
         */
        const demotedAttributes: LogAttributes = {
          ...(attributes || {}),
          [ERROR_CLASS_ATTRIBUTE_KEY]: errorClass,
        };
        const warnTime: string = new Date().toISOString();
        const serializedWarn: string | undefined = this.record(
          "WARN",
          body,
          warnTime,
          demotedAttributes,
        );

        // eslint-disable-next-line no-console
        console.warn(
          this.lineOf({
            level: "WARN",
            time: warnTime,
            body,
            serialized: serializedWarn,
            attributes: demotedAttributes,
          }),
        );

        this.emitRedacted(
          body,
          SeverityNumber.WARN,
          demotedAttributes,
          serializedWarn,
        );

        return;
      }

      /*
       * Preserve structured exception details for actionable ERROR logs when
       * an Error/Exception object was passed directly — serializeRedactedBody
       * keeps body concise (just the message) while OTLP log attributes retain
       * exception.type and exception.stacktrace (redacted via sanitizeAttributes).
       * Never attached on the demoted WARN branch above.
       */
      const errorDetails: LogAttributes = this.exceptionDetailsOf(
        message,
        body,
        attributes,
      );

      const errorAttributes: LogAttributes = {
        ...errorDetails,
        ...(attributes || {}),
        [ERROR_CLASS_ATTRIBUTE_KEY]: errorClass,
      };
      const time: string = new Date().toISOString();
      const serializedError: string | undefined = this.record(
        "ERROR",
        body,
        time,
        errorAttributes,
      );

      // eslint-disable-next-line no-console
      console.error(
        this.lineOf({
          level: "ERROR",
          time,
          body,
          serialized: serializedError,
          attributes: errorAttributes,
        }),
      );

      this.emitRedacted(
        body,
        SeverityNumber.ERROR,
        errorAttributes,
        serializedError,
      );
    }
  }

  public static warn(message: LogBody, attributes?: LogAttributes): void {
    if (this.isWritten(ConfigLogLevel.WARN, attributes)) {
      const body: LogBody = this.redactBody(message);
      const time: string = new Date().toISOString();
      const serialized: string | undefined = this.record(
        "WARN",
        body,
        time,
        attributes,
      );

      // eslint-disable-next-line no-console
      console.warn(
        this.lineOf({ level: "WARN", time, body, serialized, attributes }),
      );

      this.emitRedacted(body, SeverityNumber.WARN, attributes, serialized);
      return;
    }

    /*
     * Below LOG_LEVEL=ERROR, and not OFF: neither printed nor exported, but
     * kept in the recent logs (#12762). Diagnostic Logs and the support
     * bundle read them, and they are where a warning an install at ERROR
     * hides is found afterwards: telemetry that could not be stored, a
     * datastore a check could not read.
     */
    if (this.getLogLevel() !== ConfigLogLevel.OFF) {
      this.record("WARN", this.redactBody(message), undefined, attributes);
    }
  }

  public static debug(message: LogBody, attributes?: LogAttributes): void {
    if (this.isWritten(ConfigLogLevel.DEBUG, attributes)) {
      const body: LogBody = this.redactBody(message);
      const time: string = new Date().toISOString();
      const serialized: string | undefined = this.record(
        "DEBUG",
        body,
        time,
        attributes,
      );

      // eslint-disable-next-line no-console
      console.debug(
        this.lineOf({ level: "DEBUG", time, body, serialized, attributes }),
      );

      this.emitRedacted(body, SeverityNumber.DEBUG, attributes, serialized);
    }
  }

  public static emit(data: {
    body: LogBody;
    severityNumber: SeverityNumber;
    severityText?: string | undefined;
    attributes?: LogAttributes | undefined;
  }): void {
    this.emitRedacted(
      this.redactBody(data.body),
      data.severityNumber,
      data.attributes,
      undefined,
      data.severityText,
    );
  }

  // `body` must already have been through redactBody.
  private static emitRedacted(
    body: LogBody,
    severityNumber: SeverityNumber,
    attributes?: LogAttributes | undefined,
    preSerializedBody?: string | undefined,
    explicitSeverityText?: string | undefined,
  ): void {
    const severityText: string =
      explicitSeverityText || this.severityTextFor(severityNumber);

    this.incrementLogCounter(severityText);

    try {
      const logger: TelemetryLogger | null = OneUptimeTelemetry.getLogger();

      if (logger === null) {
        return;
      }

      /*
       * Merge ambient TelemetryContext attributes (projectId, userId,
       * monitorId, requestId, ...) into every log record. Attributes passed
       * explicitly to the log call take precedence over the ambient context.
       */
      const sanitizedAttributes:
        | Record<string, string | number | boolean>
        | undefined = this.sanitizeAttributes(
        TelemetryContext.getAttributes(),
        attributes,
      );

      logger.emit({
        body:
          preSerializedBody !== undefined
            ? preSerializedBody
            : this.serializeRedactedBody(body),
        severityNumber: severityNumber,
        severityText: severityText,
        ...(sanitizedAttributes ? { attributes: sanitizedAttributes } : {}),
      });
    } catch {
      // Never let logging errors propagate
    }
  }

  public static trace(message: LogBody, attributes?: LogAttributes): void {
    if (this.isWritten(ConfigLogLevel.DEBUG, attributes)) {
      const body: LogBody = this.redactBody(message);
      const time: string = new Date().toISOString();
      const serialized: string | undefined = this.record(
        "TRACE",
        body,
        time,
        attributes,
      );
      const line: string = this.lineOf({
        level: "TRACE",
        time,
        body,
        serialized,
        attributes,
      });

      if (this.getLogFormat() === ConfigLogFormat.JSON) {
        // console.trace adds where it was called from, over many lines.
        // eslint-disable-next-line no-console
        console.debug(line);
      } else {
        // eslint-disable-next-line no-console
        console.trace(line);
      }

      this.emitRedacted(body, SeverityNumber.TRACE, attributes, serialized);
    }
  }
}
