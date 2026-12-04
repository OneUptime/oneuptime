import type { EnvironmentConfigWarning } from "../EnvironmentConfig";
import { formatPlainLogLine } from "./LogLine";

/*
 * READING A SETTING, AND SAYING WHEN IT CANNOT BE READ (#12876)
 *
 * A setting OneUptime could not read used to fall back to its default
 * without a word: DISABLE_INSTANCE_CHECK_IN=TRUE left the daily check-in
 * on, 15m read as 15, HTTPS as http. The server's settings are read by these
 * parsers and EnvironmentConfig.parseIntEnvVar, which keep the default for
 * a value they cannot read and say so: once in the log, and on the Health
 * page of the Admin Dashboard (Environment configuration), from the list
 * getEnvironmentConfigWarnings returns. Tests/Ops/
 * ServerSettingsReadByParsers.test.js keeps it so.
 *
 * This file imports nothing that imports EnvironmentConfig, so a module
 * EnvironmentConfig imports, or the Logger, can read its settings with it
 * too. EnvironmentConfig keeps its list here (ENVIRONMENT_CONFIG_WARNINGS)
 * and re-exports these parsers beside parseIntEnvVar.
 */

// What the parsers here and EnvironmentConfig's say, in the order they said it.
export const ENVIRONMENT_CONFIG_WARNINGS: Array<EnvironmentConfigWarning> = [];

export interface EnvParseOptions {
  // Where to read from: process.env unless given.
  env?: NodeJS.ProcessEnv | undefined;
  // Keep it for the Health page (default true).
  recordWarning?: boolean | undefined;
  // Say it in the log (default true).
  logWarning?: boolean | undefined;
}

/*
 * Keeps a warning, and says it in the log. A setting read again - on every
 * request, by a reader that reads it when asked - is said once, not once a
 * request: a warning kept already is neither kept nor said again.
 *
 * The log line goes to stderr through console.warn, in the shape of every
 * other line (LOG_FORMAT, #12829): the Logger cannot be imported here, as
 * it reads its own settings from EnvironmentConfig. StartServer says every
 * kept warning again through the Logger at boot.
 */
export function recordEnvironmentConfigWarningOnce(
  warning: EnvironmentConfigWarning,
  options?: EnvParseOptions | undefined,
): void {
  if (options?.recordWarning !== false) {
    const isKept: boolean = ENVIRONMENT_CONFIG_WARNINGS.some(
      (kept: EnvironmentConfigWarning): boolean => {
        return (
          kept.envVar === warning.envVar &&
          kept.rawValue === warning.rawValue &&
          kept.reason === warning.reason
        );
      },
    );

    if (isKept) {
      return;
    }

    ENVIRONMENT_CONFIG_WARNINGS.push(warning);
  }

  if (options?.logWarning !== false) {
    // eslint-disable-next-line no-console
    console.warn(formatPlainLogLine("WARN", warning.message));
  }
}

// Keeps `defaultValue` for a value that cannot be read, and says so.
export function refuseEnvValue<T extends number | string | boolean | null>(
  data: {
    envVar: string;
    rawValue: string;
    defaultValue: T;
    reason: string;
    // How to write it instead, when there is a short way to say it.
    hint?: string | undefined;
  },
  options?: EnvParseOptions | undefined,
): T {
  recordEnvironmentConfigWarningOnce(
    {
      envVar: data.envVar,
      rawValue: data.rawValue,
      fallbackValue: data.defaultValue,
      reason: data.reason,
      message: `Invalid environment variable ${data.envVar}="${data.rawValue}" (${data.reason}). Falling back to default ${String(data.defaultValue)}.${data.hint ? ` ${data.hint}` : ""}`,
    },
    options,
  );

  return data.defaultValue;
}

/*
 * The value as set, or undefined when it is unset or blank. Read from
 * envSource, as parseIntEnvVar reads, so Tests/Ops/Utils/
 * ServerEnvironmentReads finds each setting read through these parsers.
 */
function readSet(
  name: string,
  options?: EnvParseOptions | undefined,
): string | undefined {
  const envSource: NodeJS.ProcessEnv = options?.env || process.env;
  const rawValue: string | undefined = envSource[name];

  return rawValue === undefined || rawValue.trim() === ""
    ? undefined
    : rawValue;
}

export interface ParseBooleanEnvVarOptions extends EnvParseOptions {
  /*
   * Only true and false exactly as written - in lower case, nothing around
   * them - for a setting something else reads exactly so: the ingress reads
   * PROVISION_SSL, and the frontends BILLING_ENABLED. Any other spelling
   * keeps the default, as it does there, and says so.
   */
  isExact?: boolean | undefined;
}

/*
 * A switch: true or false, in any case, whitespace around it ignored. Unset
 * or blank is the default. Anything else - 1, yes, on - keeps the default
 * and says how to write it: whether those mean true is not OneUptime's to
 * guess.
 */
export function parseBooleanEnvVar(
  name: string,
  defaultValue: boolean,
  options?: ParseBooleanEnvVarOptions | undefined,
): boolean {
  const rawValue: string | undefined = readSet(name, options);

  if (rawValue === undefined) {
    return defaultValue;
  }

  const value: string = options?.isExact
    ? rawValue
    : rawValue.trim().toLowerCase();

  if (value === "true") {
    return true;
  }

  if (value === "false") {
    return false;
  }

  return refuseEnvValue(
    {
      envVar: name,
      rawValue: rawValue,
      defaultValue: defaultValue,
      reason: options?.isExact
        ? "expected true or false, exactly as written"
        : "expected true or false",
      hint: `Set ${name}=true or ${name}=false.`,
    },
    options,
  );
}

export interface ParseEnumEnvVarOptions extends EnvParseOptions {
  /*
   * Only the values exactly as written, for a setting something else reads
   * exactly so: the frontends read HTTP_PROTOCOL. Any other spelling keeps
   * the default, as it does there, and says so.
   */
  isExact?: boolean | undefined;
}

/*
 * One of `values`, in any case and whitespace around it ignored unless
 * isExact, and returned as `values` writes it. Unset or blank is the
 * default; anything else keeps the default and names the values it takes.
 */
export function parseEnumEnvVar<T extends string>(
  name: string,
  values: ReadonlyArray<T>,
  defaultValue: T,
  options?: ParseEnumEnvVarOptions | undefined,
): T {
  const rawValue: string | undefined = readSet(name, options);

  if (rawValue === undefined) {
    return defaultValue;
  }

  const found: T | undefined = values.find((candidate: T): boolean => {
    return options?.isExact
      ? candidate === rawValue
      : candidate.toLowerCase() === rawValue.trim().toLowerCase();
  });

  if (found !== undefined) {
    return found;
  }

  return refuseEnvValue(
    {
      envVar: name,
      rawValue: rawValue,
      defaultValue: defaultValue,
      reason: `expected ${listed(values)}${options?.isExact ? ", exactly as written" : ""}`,
    },
    options,
  );
}

export interface ParseNumberEnvVarOptions extends EnvParseOptions {
  // The smallest value it takes (default: any).
  min?: number | undefined;
  // Whether the smallest value is itself refused: above 0, rather than from 0.
  isMinExcluded?: boolean | undefined;
  // The largest value it takes (default: any).
  max?: number | undefined;
  // Whole numbers only.
  isInteger?: boolean | undefined;
}

/*
 * A number written as a number: 1.5, 0.25, 1e3. Unlike parseFloat, which
 * reads 15m as 15, and Number, which reads a blank as 0, anything else keeps
 * the default and says so, as does a number out of range.
 */
export function parseNumberEnvVar(
  name: string,
  defaultValue: number,
  options?: ParseNumberEnvVarOptions | undefined,
): number {
  const rawValue: string | undefined = readSet(name, options);

  if (rawValue === undefined) {
    return defaultValue;
  }

  const value: number = Number(rawValue.trim());
  const min: number | undefined = options?.min;
  const max: number | undefined = options?.max;
  let reason: string | null = null;

  if (
    !Number.isFinite(value) ||
    (options?.isInteger && !Number.isSafeInteger(value))
  ) {
    reason = options?.isInteger
      ? "expected a whole number"
      : "expected a number";
  } else if (
    min !== undefined &&
    (options?.isMinExcluded ? value <= min : value < min)
  ) {
    reason = options?.isMinExcluded
      ? `must be more than ${min}`
      : `must be at least ${min}`;
  } else if (max !== undefined && value > max) {
    reason = `must be at most ${max}`;
  }

  if (reason === null) {
    return value;
  }

  return refuseEnvValue(
    {
      envVar: name,
      rawValue: rawValue,
      defaultValue: defaultValue,
      reason: reason,
    },
    options,
  );
}

// "a", "a or b", "a, b or c".
function listed(values: ReadonlyArray<string>): string {
  if (values.length <= 1) {
    return values.join("");
  }

  return `${values.slice(0, -1).join(", ")} or ${values[values.length - 1]}`;
}
