import { isJsonRequested, printError, printHint } from "./OutputFormatter";

export enum ExitCode {
  Success = 0,
  GeneralError = 1,
  AuthError = 2,
  NotFound = 3,
}

// Where an error happened, so its hint can name the command to run next.
export interface ErrorContext {
  // The resource command: `incident`.
  resource?: string | undefined;
  // Its subcommand: `create`.
  operation?: string | undefined;
  /*
   * What to do next, from a command that knows better than the error's
   * kind: a delete OneUptime refused for the choices it needs says which
   * flags give them (Utils/DeleteChoiceFlags). It takes the place of the
   * hint an error OneUptime refused with would otherwise have.
   */
  hint?: string | null | undefined;
}

/*
 * An error as the CLI reports it: the line it prints - the same line it
 * always printed, which scripts and the docs quote - the code it exits
 * with, the HTTP status OneUptime answered with when it answered, and what
 * to do about it.
 */
export interface DescribedError {
  exitCode: ExitCode;
  // "Authentication error: API error (400): Invalid API Key".
  line: string;
  // The error's own message, without the CLI's prefix.
  message: string;
  status: number | null;
  hint: string | null;
}

// "API error (422): ..." - the status ApiClient puts first.
const API_ERROR_STATUS: RegExp = /^API error \((\d{3})\)/;

function statusOf(message: string): number | null {
  const match: RegExpMatchArray | null = message.match(API_ERROR_STATUS);

  return match ? Number(match[1]) : null;
}

/*
 * Whether an error is about the API key. The key is matched in any case:
 * OneUptime refuses a key with "Invalid API Key" and a request without one
 * with "API Key not found in the request header", and a key below its plan
 * with "API keys need the ... plan". Matched only as "API key", the first
 * exited as a general error and the second as "Not found".
 *
 * A 401 is told by the status OneUptime answered with, never by "401"
 * anywhere in the message: a request that could not reach
 * http://127.0.0.1:40123, or a refusal naming a record whose ID holds
 * "401", is not about the key.
 */
function isAuthError(message: string, status: number | null): boolean {
  return (
    status === 401 ||
    message.toLowerCase().includes("api key") ||
    message.includes("credentials") ||
    message.includes("Unauthorized")
  );
}

// A 404 is told by the status too, as a 401 is.
function isNotFound(message: string, status: number | null): boolean {
  return status === 404 || message.includes("not found");
}

const KEYS_PAGE: string = "Project Settings → Advanced → API Keys";

function authHint(message: string, status: number | null): string | null {
  if (message.includes("No credentials found")) {
    return null;
  }

  if (status === 402) {
    return "Upgrade the project to the plan the message names: the same key works again once it is on it.";
  }

  if (message.includes("not found in the request header")) {
    return "Pass --api-key, set ONEUPTIME_API_KEY, or run `oneuptime login <api-key> <instance-url>`.";
  }

  /*
   * A key is stored as its hash and shown only once, when it is made or
   * reset (#8902): the page says how it ends, never what it is.
   */
  return `Find the key in ${KEYS_PAGE} by how it ends, and check its Expires date there. A key is shown only once: if you no longer have it, reset it there. Then run \`oneuptime login\` again, or set ONEUPTIME_API_KEY.`;
}

function notFoundHint(context: ErrorContext): string {
  return context.resource
    ? `\`oneuptime ${context.resource} list\` shows the ones this key may read.`
    : "Check the ID, and that the key may read it.";
}

function generalHint(
  message: string,
  status: number | null,
  context: ErrorContext,
): string | null {
  if (status === 422 && message.toLowerCase().includes("permission")) {
    return `Give the API key one of the permissions the message names, in ${KEYS_PAGE}.`;
  }

  if (
    status === 400 &&
    context.resource &&
    (context.operation === "create" || context.operation === "update")
  ) {
    return `\`oneuptime ${context.resource} fields\` lists every field, and the flag that sets it.`;
  }

  if (message.startsWith("Invalid JSON")) {
    return "In Bash and zsh, wrap JSON in single quotes. Or put it in a file and use --file.";
  }

  if (message.startsWith("Request failed")) {
    return "Check the address with `oneuptime whoami`: it is the one you open OneUptime at, such as https://oneuptime.com.";
  }

  if (message.startsWith('Context "') && message.endsWith("does not exist.")) {
    return "`oneuptime context list` shows the saved contexts.";
  }

  return null;
}

// How the CLI reports an error: what it prints, and how it exits.
export function describeError(
  error: unknown,
  context: ErrorContext = {},
): DescribedError {
  if (!(error instanceof Error)) {
    const message: string = String(error);

    return {
      exitCode: ExitCode.GeneralError,
      line: `Error: ${message}`,
      message,
      status: null,
      hint: null,
    };
  }

  const message: string = error.message;
  const status: number | null = statusOf(message);

  if (isAuthError(message, status)) {
    return {
      exitCode: ExitCode.AuthError,
      line: `Authentication error: ${message}`,
      message,
      status,
      hint: authHint(message, status),
    };
  }

  if (isNotFound(message, status)) {
    return {
      exitCode: ExitCode.NotFound,
      line: `Not found: ${message}`,
      message,
      status,
      hint: notFoundHint(context),
    };
  }

  return {
    exitCode: ExitCode.GeneralError,
    line: message.includes("API error") ? message : `Error: ${message}`,
    message,
    status,
    hint: context.hint || generalHint(message, status, context),
  };
}

/*
 * Reports an error and exits. On standard error, so standard output holds
 * only answers: the line, then what to do. Asked for JSON (--json, -o
 * json), one JSON object instead, with the same fields every time:
 *
 *   {"error":{"message":"...","status":422,"exitCode":1,"hint":"..."}}
 */
export function handleError(error: unknown, context: ErrorContext = {}): never {
  const described: DescribedError = describeError(error, context);

  if (isJsonRequested()) {
    // eslint-disable-next-line no-console
    console.error(
      JSON.stringify({
        error: {
          message: described.message,
          status: described.status,
          exitCode: described.exitCode,
          hint: described.hint,
        },
      }),
    );
  } else {
    printError(described.line);

    if (described.hint) {
      printHint(described.hint);
    }
  }

  return process.exit(described.exitCode);
}
