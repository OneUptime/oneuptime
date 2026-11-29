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

/*
 * Prompt for a secret (such as an API key) without echoing characters back to
 * the terminal. Falls back to standard line reading when raw mode is not
 * available.
 */
export async function promptSecret(prompt: string): Promise<string> {
  const stdin: NodeJS.ReadStream = process.stdin;
  const stderr: NodeJS.WriteStream = process.stderr;

  if (!stdin.isTTY || typeof stdin.setRawMode !== "function") {
    const rl: readline.Interface = readline.createInterface({
      input: stdin,
      output: stderr,
    });

    return new Promise<string>((resolve: (value: string) => void) => {
      rl.question(`${prompt}: `, (answer: string) => {
        rl.close();
        resolve(answer.trim());
      });
    });
  }

  stderr.write(`${prompt}: `);

  return new Promise<string>(
    (resolve: (value: string) => void, reject: (reason?: unknown) => void) => {
      const wasRaw: boolean = Boolean(stdin.isRaw);
      let value: string = "";

      stdin.setRawMode(true);
      stdin.resume();
      stdin.setEncoding("utf8");

      const cleanup: () => void = (): void => {
        stdin.removeListener("data", onData);
        stdin.setRawMode(wasRaw);
        stdin.pause();
      };

      const onData: (chunk: string) => void = (chunk: string): void => {
        for (const ch of chunk) {
          if (ch === "\r" || ch === "\n") {
            cleanup();
            stderr.write("\n");
            resolve(value.trim());
            return;
          }

          // Ctrl-C
          if (ch === "\u0003") {
            cleanup();
            stderr.write("\n");
            reject(new Error("Input cancelled."));
            return;
          }

          // Backspace / DEL
          if (ch === "\u007f" || ch === "\b") {
            if (value.length > 0) {
              value = value.slice(0, -1);
            }
            continue;
          }

          value += ch;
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
