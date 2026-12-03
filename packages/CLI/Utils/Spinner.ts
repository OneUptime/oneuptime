import { isJsonRequested } from "../Core/OutputFormatter";

const SPINNER_FRAMES: ReadonlyArray<string> = [
  "⠋",
  "⠙",
  "⠹",
  "⠸",
  "⠼",
  "⠴",
  "⠦",
  "⠧",
  "⠇",
  "⠏",
];

const SPINNER_INTERVAL_MS: number = 80;

export interface Spinner {
  readonly enabled: boolean;
  start: () => Spinner;
  update: (message: string) => void;
  stop: () => void;
}

export interface SpinnerOptions {
  disabled?: boolean | undefined;
  stream?: NodeJS.WriteStream | undefined;
}

function isSpinnerDisabled(
  stream: NodeJS.WriteStream,
  explicitlyDisabled?: boolean,
): boolean {
  if (explicitlyDisabled) {
    return true;
  }

  if (!stream.isTTY) {
    return true;
  }

  if (
    process.env["NO_COLOR"] !== undefined ||
    process.argv.includes("--no-color")
  ) {
    return true;
  }

  if (isJsonRequested()) {
    return true;
  }

  return false;
}

/*
 * Zero-dependency stderr TTY spinner for long-running CLI operations
 * (`login`, `doctor`, `list --all`). Automatically becomes a silent no-op
 * when stderr is not a TTY, when JSON output is requested, or when color
 * output is disabled via NO_COLOR / --no-color.
 */
export function createSpinner(
  initialMessage: string,
  options: SpinnerOptions = {},
): Spinner {
  const stream: NodeJS.WriteStream = options.stream || process.stderr;
  const enabled: boolean = !isSpinnerDisabled(stream, options.disabled);

  let currentMessage: string = initialMessage;
  let frameIndex: number = 0;
  let timer: ReturnType<typeof setInterval> | null = null;
  let active: boolean = false;

  const render: () => void = (): void => {
    if (!enabled || !active) {
      return;
    }

    const frame: string = SPINNER_FRAMES[frameIndex % SPINNER_FRAMES.length]!;
    frameIndex = (frameIndex + 1) % SPINNER_FRAMES.length;
    stream.write(`\r\x1b[2K${frame} ${currentMessage}`);
  };

  const spinner: Spinner = {
    enabled,
    start: (): Spinner => {
      if (!enabled || active) {
        return spinner;
      }

      active = true;
      frameIndex = 0;
      render();
      timer = setInterval(render, SPINNER_INTERVAL_MS);

      // Never keep the Node.js event loop alive if a command exits early.
      if (typeof timer.unref === "function") {
        timer.unref();
      }

      return spinner;
    },
    update: (message: string): void => {
      currentMessage = message;

      if (enabled && active) {
        const frame: string =
          SPINNER_FRAMES[
            (frameIndex === 0 ? 0 : frameIndex - 1) % SPINNER_FRAMES.length
          ]!;
        stream.write(`\r\x1b[2K${frame} ${currentMessage}`);
      }
    },
    stop: (): void => {
      if (timer) {
        clearInterval(timer);
        timer = null;
      }

      if (enabled && active) {
        active = false;
        stream.write("\r\x1b[2K");
      }
    },
  };

  return spinner;
}
