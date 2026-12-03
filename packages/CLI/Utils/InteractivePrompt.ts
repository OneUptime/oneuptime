import * as readline from "readline";

export function isInteractiveTerminal(): boolean {
  return Boolean(process.stdin.isTTY && process.stdout.isTTY);
}

/*
 * Ask for explicit yes/no confirmation on stderr (so stdout stays clean for
 * structured output). Only "y" or "yes" (case-insensitive) confirms.
 */
export async function confirmAction(message: string): Promise<boolean> {
  const rl: readline.Interface = readline.createInterface({
    input: process.stdin,
    output: process.stderr,
  });

  return new Promise<boolean>((resolve: (value: boolean) => void) => {
    rl.question(`${message} [y/N] `, (answer: string) => {
      rl.close();
      const normalized: string = answer.trim().toLowerCase();
      resolve(normalized === "y" || normalized === "yes");
    });
  });
}

/*
 * Prompt for a single line of text on stderr, falling back to defaultValue
 * when the user presses Enter on an empty line.
 */
export async function promptText(
  prompt: string,
  defaultValue?: string,
): Promise<string> {
  const rl: readline.Interface = readline.createInterface({
    input: process.stdin,
    output: process.stderr,
  });

  const label: string = defaultValue
    ? `${prompt} [${defaultValue}]: `
    : `${prompt}: `;

  return new Promise<string>((resolve: (value: string) => void) => {
    rl.question(label, (answer: string) => {
      rl.close();
      const trimmed: string = answer.trim();
      resolve(trimmed || defaultValue || "");
    });
  });
}

export interface SecretInputFeedResult {
  action: "continue" | "submit" | "cancel";
  echo: string;
}

export interface SecretInputParser {
  feed: (chunk: string) => SecretInputFeedResult;
  getValue: () => string;
}

type ParserState = "normal" | "esc" | "csi" | "ss3" | "osc" | "osc_esc";

const ESC_CHAR: string = "\x1b";
const BEL_CHAR: string = "\u0007";

function isNonPrintableControl(code: number): boolean {
  return code < 0x20 || (code >= 0x7f && code <= 0x9f);
}

/*
 * Stateful parser for raw-mode secret entry. Strips ANSI CSI sequences
 * (including bracketed-paste markers `\x1b[200~` / `\x1b[201~`, arrow keys,
 * and function keys), SS3 sequences, OSC sequences, and non-printable control
 * characters cleanly — even when an escape sequence is split across chunks.
 */
export function createSecretInputParser(): SecretInputParser {
  let state: ParserState = "normal";
  let csiParams: string = "";
  let inBracketedPaste: boolean = false;
  const chars: Array<string> = [];

  return {
    feed: (chunk: string): SecretInputFeedResult => {
      let echo: string = "";

      for (const ch of chunk) {
        const code: number = ch.charCodeAt(0);

        if (state === "esc") {
          if (ch === "[") {
            state = "csi";
            csiParams = "";
            continue;
          }

          if (ch === "O") {
            state = "ss3";
            continue;
          }

          if (ch === "]") {
            state = "osc";
            continue;
          }

          // Unknown 2-byte escape sequence: discard and resume normal input.
          state = "normal";
          continue;
        }

        if (state === "csi") {
          if (code >= 0x20 && code <= 0x3f) {
            csiParams += ch;
            continue;
          }

          if (code >= 0x40 && code <= 0x7e) {
            if (csiParams === "200" && ch === "~") {
              inBracketedPaste = true;
            } else if (csiParams === "201" && ch === "~") {
              inBracketedPaste = false;
            }
            csiParams = "";
            state = "normal";
            continue;
          }

          // Malformed CSI sequence: bail back to normal state.
          csiParams = "";
          state = "normal";
          continue;
        }

        if (state === "ss3") {
          state = "normal";
          continue;
        }

        if (state === "osc") {
          if (ch === BEL_CHAR) {
            state = "normal";
          } else if (ch === ESC_CHAR) {
            state = "osc_esc";
          }
          continue;
        }

        if (state === "osc_esc") {
          if (ch === "\\") {
            state = "normal";
          } else if (ch !== ESC_CHAR) {
            state = "osc";
          }
          continue;
        }

        // Normal state
        if (ch === ESC_CHAR) {
          state = "esc";
          continue;
        }

        // Ctrl-C always cancels immediately.
        if (ch === "\u0003") {
          return { action: "cancel", echo };
        }

        // Enter / Return submits unless inside a bracketed paste payload.
        if (ch === "\r" || ch === "\n") {
          if (inBracketedPaste) {
            continue;
          }
          return { action: "submit", echo };
        }

        // Ctrl-D submits non-empty input or cancels empty input.
        if (ch === "\u0004") {
          return {
            action: chars.length > 0 ? "submit" : "cancel",
            echo,
          };
        }

        // Backspace / DEL erases one character and its masked echo.
        if (ch === "\u007f" || ch === "\b") {
          if (chars.length > 0) {
            chars.pop();
            echo += "\b \b";
          }
          continue;
        }

        // Ctrl-U clears the entire line and its masked echo.
        if (ch === "\u0015") {
          if (chars.length > 0) {
            echo += "\b \b".repeat(chars.length);
            chars.length = 0;
          }
          continue;
        }

        // Ignore all other non-printable control characters.
        if (isNonPrintableControl(code)) {
          continue;
        }

        chars.push(ch);
        echo += "*";
      }

      return { action: "continue", echo };
    },
    getValue: (): string => {
      return chars.join("");
    },
  };
}

/*
 * Strip ANSI escape sequences and non-printable control characters from a
 * single-line secret string (for fallback / non-raw-mode reading).
 */
export function stripControlAndEscapeSequences(input: string): string {
  const parser: SecretInputParser = createSecretInputParser();
  parser.feed(input.replace(/[\r\n]+/g, ""));
  return parser.getValue();
}

export interface SecretPromptStreams {
  stdin?: NodeJS.ReadStream | undefined;
  stderr?: NodeJS.WriteStream | undefined;
}

/*
 * Prompt for a secret (such as an API key) in raw mode while masking echoed
 * characters as `*`, handling backspace cleanly, and stripping ANSI CSI /
 * bracketed-paste sequences so pasting keys in modern terminals never
 * corrupts authentication. Falls back to standard line reading when raw mode
 * is unavailable.
 */
export async function promptSecret(
  prompt: string,
  streams: SecretPromptStreams = {},
): Promise<string> {
  const stdin: NodeJS.ReadStream = streams.stdin || process.stdin;
  const stderr: NodeJS.WriteStream = streams.stderr || process.stderr;

  if (!stdin.isTTY || typeof stdin.setRawMode !== "function") {
    const rl: readline.Interface = readline.createInterface({
      input: stdin,
      output: stderr,
    });

    return new Promise<string>((resolve: (value: string) => void) => {
      rl.question(`${prompt}: `, (answer: string) => {
        rl.close();
        resolve(stripControlAndEscapeSequences(answer).trim());
      });
    });
  }

  stderr.write(`${prompt}: `);

  return new Promise<string>(
    (resolve: (value: string) => void, reject: (reason?: unknown) => void) => {
      const wasRaw: boolean = Boolean(stdin.isRaw);
      const parser: SecretInputParser = createSecretInputParser();

      stdin.setRawMode(true);
      stdin.resume();
      stdin.setEncoding("utf8");

      const cleanup: () => void = (): void => {
        stdin.removeListener("data", onData);
        stdin.setRawMode(wasRaw);
        stdin.pause();
      };

      const onData: (chunk: string) => void = (chunk: string): void => {
        const result: SecretInputFeedResult = parser.feed(String(chunk));

        if (result.echo) {
          stderr.write(result.echo);
        }

        if (result.action === "submit") {
          cleanup();
          stderr.write("\n");
          resolve(parser.getValue().trim());
          return;
        }

        if (result.action === "cancel") {
          cleanup();
          stderr.write("\n");
          reject(new Error("Input cancelled."));
        }
      };

      stdin.on("data", onData);
    },
  );
}

/*
 * Read all of standard input until EOF and trim surrounding whitespace. Used
 * by `oneuptime login --api-key-stdin` so keys never appear in argv or ps.
 */
export async function readStdinTrimmed(): Promise<string> {
  return new Promise<string>(
    (resolve: (value: string) => void, reject: (reason?: unknown) => void) => {
      const chunks: Array<string> = [];

      process.stdin.setEncoding("utf8");
      process.stdin.on("data", (chunk: string) => {
        chunks.push(chunk);
      });
      process.stdin.on("end", () => {
        resolve(chunks.join("").trim());
      });
      process.stdin.on("error", (error: Error) => {
        reject(error);
      });
      process.stdin.resume();
    },
  );
}
