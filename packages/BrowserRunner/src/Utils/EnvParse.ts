import { formatPlainLogLine } from "./Logger";

export interface ParseBooleanEnvVarOptions {
  // Where to read from: process.env unless given.
  env?: NodeJS.ProcessEnv | undefined;
  // Say it in the log (default true).
  logWarning?: boolean | undefined;
  // Only true and false exactly as written, in lower case with no whitespace.
  isExact?: boolean | undefined;
}

const LOGGED_WARNINGS: Set<string> = new Set();

function readSet(
  name: string,
  options?: ParseBooleanEnvVarOptions | undefined,
): string | undefined {
  const envSource: NodeJS.ProcessEnv = options?.env || process.env;
  const rawValue: string | undefined = envSource[name];

  return rawValue === undefined || rawValue.trim() === ""
    ? undefined
    : rawValue;
}

/*
 * A switch: true or false, in any case, whitespace around it ignored (unless
 * isExact). Unset or blank is the default. Anything else keeps the default
 * and says so once.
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

  if (options?.logWarning !== false) {
    const key: string = `${name}=${rawValue}`;

    if (!LOGGED_WARNINGS.has(key)) {
      LOGGED_WARNINGS.add(key);
      const reason: string = options?.isExact
        ? "expected true or false, exactly as written"
        : "expected true or false";
      // eslint-disable-next-line no-console
      console.warn(
        formatPlainLogLine(
          "WARN",
          `Invalid environment variable ${name}="${rawValue}" (${reason}). Falling back to default ${String(defaultValue)}. Set ${name}=true or ${name}=false.`,
        ),
      );
    }
  }

  return defaultValue;
}
