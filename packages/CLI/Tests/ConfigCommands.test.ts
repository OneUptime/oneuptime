import { Command } from "commander";
import * as ConfigManager from "../Core/ConfigManager";
import * as InteractivePrompt from "../Utils/InteractivePrompt";
import * as fs from "fs";
import * as path from "path";
import * as os from "os";

const mockExecuteApiRequest: jest.Mock = jest.fn();

jest.mock("../Core/ApiClient", () => {
  return {
    ...jest.requireActual("../Core/ApiClient"),
    executeApiRequest: (...args: Array<unknown>): unknown => {
      return mockExecuteApiRequest(...args);
    },
  };
});

import { registerConfigCommands } from "../Commands/ConfigCommands";
import { buildProgram } from "../Program";

// In this file's throwaway home (Tests/Setup/ThrowawayHome.ts).
const CONFIG_DIR: string = path.join(os.homedir(), ".oneuptime");
const CONFIG_FILE: string = path.join(CONFIG_DIR, "config.json");

describe("ConfigCommands", () => {
  let consoleLogSpy: jest.SpyInstance;
  let consoleErrorSpy: jest.SpyInstance;
  let exitSpy: jest.SpyInstance;

  beforeEach(() => {
    if (fs.existsSync(CONFIG_FILE)) {
      fs.unlinkSync(CONFIG_FILE);
    }
    delete process.env["ONEUPTIME_API_KEY"];
    delete process.env["ONEUPTIME_URL"];
    mockExecuteApiRequest.mockReset();
    mockExecuteApiRequest.mockResolvedValue({
      data: [{ _id: "proj-1", name: "Acme" }],
    });
    consoleLogSpy = jest.spyOn(console, "log").mockImplementation(() => {});
    consoleErrorSpy = jest.spyOn(console, "error").mockImplementation(() => {});
    exitSpy = jest.spyOn(process, "exit").mockImplementation((() => {}) as any);
  });

  afterEach(() => {
    delete process.env["ONEUPTIME_API_KEY"];
    delete process.env["ONEUPTIME_URL"];
    consoleLogSpy.mockRestore();
    consoleErrorSpy.mockRestore();
    jest.restoreAllMocks();
  });

  function createProgram(): Command {
    const program: Command = new Command();
    program.exitOverride(); // Prevent commander from calling process.exit
    program.configureOutput({
      writeOut: () => {},
      writeErr: () => {},
    });
    registerConfigCommands(program);
    return program;
  }

  describe("login command", () => {
    it("should create a context and set it as current", async () => {
      const program: Command = createProgram();
      await program.parseAsync([
        "node",
        "test",
        "login",
        "my-api-key",
        "https://example.com",
      ]);

      const ctx: ReturnType<typeof ConfigManager.getCurrentContext> =
        ConfigManager.getCurrentContext();
      expect(ctx).not.toBeNull();
      expect(ctx!.name).toBe("default");
      expect(ctx!.apiUrl).toBe("https://example.com");
      expect(ctx!.apiKey).toBe("my-api-key");
    });

    it("should use custom context name", async () => {
      const program: Command = createProgram();
      await program.parseAsync([
        "node",
        "test",
        "login",
        "key123",
        "https://prod.com",
        "--context-name",
        "production",
      ]);

      const ctx: ReturnType<typeof ConfigManager.getCurrentContext> =
        ConfigManager.getCurrentContext();
      expect(ctx!.name).toBe("production");
    });

    it("should handle login errors gracefully", async () => {
      // Mock addContext to throw
      const addCtxSpy: jest.SpyInstance = jest
        .spyOn(ConfigManager, "addContext")
        .mockImplementation(() => {
          throw new Error("Permission denied");
        });

      const program: Command = createProgram();
      await program.parseAsync([
        "node",
        "test",
        "login",
        "key123",
        "https://example.com",
      ]);

      expect(exitSpy).toHaveBeenCalledWith(1);
      addCtxSpy.mockRestore();
    });

    it("should strip trailing slashes from URL", async () => {
      const program: Command = createProgram();
      await program.parseAsync([
        "node",
        "test",
        "login",
        "key123",
        "https://example.com///",
      ]);

      const ctx: ReturnType<typeof ConfigManager.getCurrentContext> =
        ConfigManager.getCurrentContext();
      expect(ctx!.apiUrl).toBe("https://example.com");
      expect(mockExecuteApiRequest).toHaveBeenCalledWith(
        expect.objectContaining({
          apiUrl: "https://example.com",
          apiKey: "key123",
          apiPath: "/project",
          operation: "list",
        }),
      );
    });

    it("rejects invalid credentials without saving the context", async () => {
      mockExecuteApiRequest.mockRejectedValueOnce(
        new Error("API error (401): Invalid API Key"),
      );

      const program: Command = createProgram();
      await program.parseAsync([
        "node",
        "test",
        "login",
        "bad-key",
        "https://example.com",
      ]);

      expect(exitSpy).toHaveBeenCalledWith(2);
      expect(ConfigManager.getCurrentContext()).toBeNull();
    });

    it("skips server verification when --skip-verify is passed", async () => {
      const program: Command = createProgram();
      await program.parseAsync([
        "node",
        "test",
        "login",
        "offline-key",
        "https://example.com",
        "--skip-verify",
      ]);

      expect(mockExecuteApiRequest).not.toHaveBeenCalled();
      const ctx: ReturnType<typeof ConfigManager.getCurrentContext> =
        ConfigManager.getCurrentContext();
      expect(ctx).toEqual({
        name: "default",
        apiUrl: "https://example.com",
        apiKey: "offline-key",
      });
    });

    it("reads the API key from stdin when --api-key-stdin is set", async () => {
      jest
        .spyOn(InteractivePrompt, "readStdinTrimmed")
        .mockResolvedValueOnce("stdin-secret-key");

      const program: Command = buildProgram();
      program.exitOverride();
      await program.parseAsync([
        "node",
        "test",
        "login",
        "--url",
        "https://stdin.example.com",
        "--api-key-stdin",
      ]);

      const ctx: ReturnType<typeof ConfigManager.getCurrentContext> =
        ConfigManager.getCurrentContext();
      expect(ctx).toEqual({
        name: "default",
        apiUrl: "https://stdin.example.com",
        apiKey: "stdin-secret-key",
      });
      expect(mockExecuteApiRequest).toHaveBeenCalledWith(
        expect.objectContaining({
          apiUrl: "https://stdin.example.com",
          apiKey: "stdin-secret-key",
        }),
      );
    });

    it("prompts interactively for instance URL and masked API key when omitted on a TTY", async () => {
      jest
        .spyOn(InteractivePrompt, "isInteractiveTerminal")
        .mockReturnValue(true);
      const textSpy: jest.SpyInstance = jest
        .spyOn(InteractivePrompt, "promptText")
        .mockResolvedValueOnce("https://interactive.example.com");
      const secretSpy: jest.SpyInstance = jest
        .spyOn(InteractivePrompt, "promptSecret")
        .mockResolvedValueOnce("prompted-secret-key");

      const program: Command = createProgram();
      await program.parseAsync(["node", "test", "login"]);

      expect(textSpy).toHaveBeenCalledWith(
        "OneUptime instance URL",
        "https://oneuptime.com",
      );
      expect(secretSpy).toHaveBeenCalledWith("API key");
      const ctx: ReturnType<typeof ConfigManager.getCurrentContext> =
        ConfigManager.getCurrentContext();
      expect(ctx).toEqual({
        name: "default",
        apiUrl: "https://interactive.example.com",
        apiKey: "prompted-secret-key",
      });
      // Prints verified connection details after interactive login
      const printed: Array<string> = consoleLogSpy.mock.calls.map(
        (call: Array<unknown>): string => {
          return String(call[0]);
        },
      );
      expect(printed).toContain("Context: default");
      expect(printed).toContain("Host:    https://interactive.example.com");
      expect(printed).toContain("Project: Acme (proj-1)");
    });

    it("uses ONEUPTIME_API_KEY and ONEUPTIME_URL without positional arguments", async () => {
      process.env["ONEUPTIME_API_KEY"] = "env-secret-key";
      process.env["ONEUPTIME_URL"] = "https://env.example.com";

      const program: Command = createProgram();
      await program.parseAsync(["node", "test", "login"]);

      const ctx: ReturnType<typeof ConfigManager.getCurrentContext> =
        ConfigManager.getCurrentContext();
      expect(ctx).toEqual({
        name: "default",
        apiUrl: "https://env.example.com",
        apiKey: "env-secret-key",
      });
    });

    it("rejects malformed instance URLs before contacting the server", async () => {
      const program: Command = createProgram();
      await program.parseAsync([
        "node",
        "test",
        "login",
        "my-key",
        "not-a-url",
      ]);

      expect(mockExecuteApiRequest).not.toHaveBeenCalled();
      expect(exitSpy).toHaveBeenCalledWith(1);
      expect(ConfigManager.getCurrentContext()).toBeNull();
    });

    it("warns on stderr when an API key is passed as an argv positional argument on a TTY", async () => {
      const originalStderrTTY: boolean | undefined = process.stderr.isTTY;
      Object.defineProperty(process.stderr, "isTTY", {
        value: true,
        writable: true,
        configurable: true,
      });

      try {
        const program: Command = createProgram();
        await program.parseAsync([
          "node",
          "test",
          "login",
          "argv-key",
          "https://example.com",
        ]);

        expect(
          consoleErrorSpy.mock.calls.some((call: Array<unknown>): boolean => {
            return String(call[0]).includes("shell history");
          }),
        ).toBe(true);
      } finally {
        Object.defineProperty(process.stderr, "isTTY", {
          value: originalStderrTTY,
          writable: true,
          configurable: true,
        });
      }
    });
  });

  describe("context list command", () => {
    it("should show message when no contexts exist", async () => {
      const program: Command = createProgram();
      await program.parseAsync(["node", "test", "context", "list"]);
      expect(consoleLogSpy).toHaveBeenCalled();
    });

    it("should list contexts with current marker", async () => {
      ConfigManager.addContext({
        name: "a",
        apiUrl: "https://a.com",
        apiKey: "k1",
      });
      ConfigManager.addContext({
        name: "b",
        apiUrl: "https://b.com",
        apiKey: "k2",
      });

      const program: Command = createProgram();
      await program.parseAsync(["node", "test", "context", "list"]);
      expect(consoleLogSpy).toHaveBeenCalled();
    });
  });

  describe("context list output format through the CLI entry point", () => {
    const originalIsTTY: boolean | undefined = process.stdout.isTTY;

    function setStdoutIsTTY(value: boolean | undefined): void {
      Object.defineProperty(process.stdout, "isTTY", {
        value,
        writable: true,
        configurable: true,
      });
    }

    beforeEach(() => {
      ConfigManager.addContext({
        name: "a",
        apiUrl: "https://a.com",
        apiKey: "secret-key-a",
      });
      ConfigManager.addContext({
        name: "b",
        apiUrl: "https://b.com",
        apiKey: "secret-key-b",
      });
    });

    afterEach(() => {
      setStdoutIsTTY(originalIsTTY);
    });

    it.each([
      { argv: ["context", "list", "-o", "json"], tty: true },
      { argv: ["--output", "json", "context", "list"], tty: true },
      { argv: ["context", "list"], tty: false },
    ])(
      "prints JSON without API keys for $argv, tty=$tty",
      async ({ argv, tty }: { argv: string[]; tty: boolean }) => {
        setStdoutIsTTY(tty);

        await buildProgram().parseAsync(["node", "test", ...argv]);

        expect(consoleLogSpy).toHaveBeenCalledTimes(1);
        const output: string = consoleLogSpy.mock.calls[0][0];
        expect(JSON.parse(output)).toEqual([
          { name: "a", apiUrl: "https://a.com", isCurrent: true },
          { name: "b", apiUrl: "https://b.com", isCurrent: false },
        ]);
        expect(output).not.toContain("secret-key");
      },
    );

    it.each([
      { argv: ["context", "list", "-o", "table"], tty: false },
      { argv: ["-o", "wide", "context", "list"], tty: false },
      { argv: ["context", "list"], tty: true },
    ])(
      "prints the table for $argv, tty=$tty",
      async ({ argv, tty }: { argv: string[]; tty: boolean }) => {
        setStdoutIsTTY(tty);

        await buildProgram().parseAsync(["node", "test", ...argv]);

        expect(consoleLogSpy).toHaveBeenCalledTimes(1);
        const output: string = consoleLogSpy.mock.calls[0][0];
        expect(output).toContain("─");
        expect(output).toContain("https://a.com");
        expect(output).not.toContain("secret-key");
      },
    );

    it("prints an empty JSON array when no contexts exist", async () => {
      ConfigManager.removeContext("a");
      ConfigManager.removeContext("b");
      setStdoutIsTTY(true);

      await buildProgram().parseAsync([
        "node",
        "test",
        "context",
        "list",
        "-o",
        "json",
      ]);

      expect(consoleLogSpy).toHaveBeenCalledTimes(1);
      expect(JSON.parse(consoleLogSpy.mock.calls[0][0])).toEqual([]);
    });
  });

  describe("context use command", () => {
    it("should switch to the specified context", async () => {
      ConfigManager.addContext({
        name: "a",
        apiUrl: "https://a.com",
        apiKey: "k1",
      });
      ConfigManager.addContext({
        name: "b",
        apiUrl: "https://b.com",
        apiKey: "k2",
      });

      const program: Command = createProgram();
      await program.parseAsync(["node", "test", "context", "use", "b"]);

      const current: ReturnType<typeof ConfigManager.getCurrentContext> =
        ConfigManager.getCurrentContext();
      expect(current!.name).toBe("b");
    });

    it("should handle non-existent context with hint and JSON error envelope", async () => {
      const program: Command = createProgram();
      await program.parseAsync(["node", "test", "context", "use", "nope"]);

      expect(exitSpy).toHaveBeenCalledWith(1);
      expect(
        consoleErrorSpy.mock.calls.some((call: Array<unknown>): boolean => {
          return String(call[0]).includes("oneuptime context list");
        }),
      ).toBe(true);

      consoleErrorSpy.mockClear();
      exitSpy.mockClear();
      const origArgv: Array<string> = [...process.argv];
      process.argv = ["node", "test", "context", "use", "nope", "--json"];

      try {
        await createProgram().parseAsync([
          "node",
          "test",
          "context",
          "use",
          "nope",
          "--json",
        ]);
        expect(exitSpy).toHaveBeenCalledWith(1);
        const envelope: { error: { message: string; hint: string } } =
          JSON.parse(String(consoleErrorSpy.mock.calls[0][0]));
        expect(envelope.error.message).toBe('Context "nope" does not exist.');
        expect(envelope.error.hint).toContain("oneuptime context list");
      } finally {
        process.argv = origArgv;
      }
    });
  });

  describe("context current command", () => {
    it("should show current context info", async () => {
      ConfigManager.addContext({
        name: "myctx",
        apiUrl: "https://myctx.com",
        apiKey: "abcdefghijklm",
      });

      const program: Command = createProgram();
      await program.parseAsync(["node", "test", "context", "current"]);

      // Check that masked key is shown
      expect(consoleLogSpy).toHaveBeenCalledWith("Context: myctx");
      expect(consoleLogSpy).toHaveBeenCalledWith("URL:     https://myctx.com");
      // Key should be masked: abcd****jklm
      expect(consoleLogSpy).toHaveBeenCalledWith(
        expect.stringContaining("****"),
      );
    });

    it("should show message when no current context", async () => {
      const program: Command = createProgram();
      await program.parseAsync(["node", "test", "context", "current"]);
      expect(consoleLogSpy).toHaveBeenCalled();
    });

    it("should mask short API keys", async () => {
      ConfigManager.addContext({
        name: "short",
        apiUrl: "https://s.com",
        apiKey: "abc",
      });

      const program: Command = createProgram();
      await program.parseAsync(["node", "test", "context", "current"]);

      expect(consoleLogSpy).toHaveBeenCalledWith("API Key: ****");
    });
  });

  describe("context delete command", () => {
    it("should delete a context", async () => {
      ConfigManager.addContext({
        name: "todelete",
        apiUrl: "https://del.com",
        apiKey: "k1",
      });

      const program: Command = createProgram();
      await program.parseAsync([
        "node",
        "test",
        "context",
        "delete",
        "todelete",
      ]);

      const contexts: ReturnType<typeof ConfigManager.listContexts> =
        ConfigManager.listContexts();
      expect(contexts).toHaveLength(0);
    });

    it("should handle deletion of non-existent context with hint and JSON error envelope", async () => {
      const program: Command = createProgram();
      await program.parseAsync([
        "node",
        "test",
        "context",
        "delete",
        "nonexistent",
      ]);

      expect(exitSpy).toHaveBeenCalledWith(1);
      expect(
        consoleErrorSpy.mock.calls.some((call: Array<unknown>): boolean => {
          return String(call[0]).includes("oneuptime context list");
        }),
      ).toBe(true);

      consoleErrorSpy.mockClear();
      exitSpy.mockClear();
      const origArgv: Array<string> = [...process.argv];
      process.argv = [
        "node",
        "test",
        "context",
        "delete",
        "nonexistent",
        "--json",
      ];

      try {
        await createProgram().parseAsync([
          "node",
          "test",
          "context",
          "delete",
          "nonexistent",
          "--json",
        ]);
        expect(exitSpy).toHaveBeenCalledWith(1);
        const envelope: { error: { message: string; hint: string } } =
          JSON.parse(String(consoleErrorSpy.mock.calls[0][0]));
        expect(envelope.error.message).toBe(
          'Context "nonexistent" does not exist.',
        );
        expect(envelope.error.hint).toContain("oneuptime context list");
      } finally {
        process.argv = origArgv;
      }
    });
  });
});
