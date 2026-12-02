import { EventEmitter } from "events";
import {
  createSecretInputParser,
  promptSecret,
  SecretInputParser,
  stripControlAndEscapeSequences,
} from "../Utils/InteractivePrompt";

class MockRawStdin extends EventEmitter {
  public isTTY: boolean = true;
  public isRaw: boolean = false;
  public paused: boolean = false;
  public encoding: string | null = null;

  public setRawMode(mode: boolean): this {
    this.isRaw = mode;
    return this;
  }

  public resume(): this {
    this.paused = false;
    return this;
  }

  public pause(): this {
    this.paused = true;
    return this;
  }

  public setEncoding(enc: string): this {
    this.encoding = enc;
    return this;
  }
}

class MockStderr {
  public chunks: Array<string> = [];

  public write(text: string): boolean {
    this.chunks.push(text);
    return true;
  }

  public get output(): string {
    return this.chunks.join("");
  }
}

describe("InteractivePrompt secret entry", () => {
  describe("createSecretInputParser", () => {
    it("strips bracketed paste markers (CSI 200~ / 201~) and echoes asterisks per accepted character", () => {
      const parser: SecretInputParser = createSecretInputParser();

      const res: ReturnType<SecretInputParser["feed"]> = parser.feed(
        "\x1b[200~sk-live-12345\x1b[201~",
      );

      expect(res.action).toBe("continue");
      expect(parser.getValue()).toBe("sk-live-12345");
      expect(res.echo).toBe("*".repeat("sk-live-12345".length));

      const submit: ReturnType<SecretInputParser["feed"]> = parser.feed("\r");
      expect(submit.action).toBe("submit");
      expect(parser.getValue()).toBe("sk-live-12345");
    });

    it("handles bracketed paste sequences split across multiple chunks and ignores embedded newlines", () => {
      const parser: SecretInputParser = createSecretInputParser();

      expect(parser.feed("\x1b[2").action).toBe("continue");
      expect(parser.feed("00~my-secret-").action).toBe("continue");
      // Trailing newline inside bracketed paste must not submit early or leak 201~
      expect(parser.feed("key-999\n\x1b[20").action).toBe("continue");
      expect(parser.feed("1~").action).toBe("continue");
      expect(parser.getValue()).toBe("my-secret-key-999");

      expect(parser.feed("\r").action).toBe("submit");
      expect(parser.getValue()).toBe("my-secret-key-999");
    });

    it("strips arrow keys, function keys, SS3, OSC, and non-printable control characters", () => {
      const parser: SecretInputParser = createSecretInputParser();

      const res: ReturnType<SecretInputParser["feed"]> = parser.feed(
        "ab\x1b[A\x1b[B\x1b[C\x1b[D\x1b[1;5C\x1bOP\x1b]0;title\u0007\u0001\u0002\tcd",
      );

      expect(res.action).toBe("continue");
      expect(parser.getValue()).toBe("abcd");
      expect(res.echo).toBe("****");
    });

    it("handles backspace (DEL and BS) and Ctrl-U with matching stderr erase sequences", () => {
      const parser: SecretInputParser = createSecretInputParser();

      const typed: ReturnType<SecretInputParser["feed"]> =
        parser.feed("abcde\u007f\b");
      expect(parser.getValue()).toBe("abc");
      expect(typed.echo).toBe("*****\b \b\b \b");

      const cleared: ReturnType<SecretInputParser["feed"]> =
        parser.feed("\u0015xy");
      expect(parser.getValue()).toBe("xy");
      expect(cleared.echo).toBe("\b \b\b \b\b \b**");
    });

    it("cancels on Ctrl-C", () => {
      const parser: SecretInputParser = createSecretInputParser();
      parser.feed("partial");
      const res: ReturnType<SecretInputParser["feed"]> = parser.feed("\u0003");
      expect(res.action).toBe("cancel");
    });
  });

  describe("stripControlAndEscapeSequences", () => {
    it("removes ANSI sequences and control chars from raw strings", () => {
      expect(
        stripControlAndEscapeSequences("\x1b[200~api-key-abc\x1b[201~\x1b[A"),
      ).toBe("api-key-abc");
    });
  });

  describe("promptSecret in raw TTY mode", () => {
    it("reads a bracketed-pasted API key cleanly, masks output with *, and restores raw mode", async () => {
      const stdin: MockRawStdin = new MockRawStdin();
      const stderr: MockStderr = new MockStderr();

      const promise: Promise<string> = promptSecret("API key", {
        stdin: stdin as unknown as NodeJS.ReadStream,
        stderr: stderr as unknown as NodeJS.WriteStream,
      });

      expect(stdin.isRaw).toBe(true);
      expect(stderr.output).toBe("API key: ");

      stdin.emit("data", "\x1b[200~ou-secret-key-42\x1b[201~");
      stdin.emit("data", "\u007f"); // delete '2'
      stdin.emit("data", "9\r");

      const result: string = await promise;

      expect(result).toBe("ou-secret-key-49");
      expect(stdin.isRaw).toBe(false);
      expect(stdin.paused).toBe(true);
      expect(stderr.output).toBe(
        `API key: ${"*".repeat("ou-secret-key-42".length)}\b \b*\n`,
      );
    });

    it("rejects with 'Input cancelled.' on Ctrl-C and restores raw mode", async () => {
      const stdin: MockRawStdin = new MockRawStdin();
      const stderr: MockStderr = new MockStderr();

      const promise: Promise<string> = promptSecret("API key", {
        stdin: stdin as unknown as NodeJS.ReadStream,
        stderr: stderr as unknown as NodeJS.WriteStream,
      });

      stdin.emit("data", "abc\u0003");

      await expect(promise).rejects.toThrow("Input cancelled.");
      expect(stdin.isRaw).toBe(false);
      expect(stdin.paused).toBe(true);
    });
  });
});
