import { Command } from "commander";
import { registerUtilityCommands } from "../Commands/UtilityCommands";
import { buildProgram } from "../Program";
import * as ConfigManager from "../Core/ConfigManager";
import * as fs from "fs";
import * as path from "path";
import * as os from "os";

// In this file's throwaway home (Tests/Setup/ThrowawayHome.ts).
const CONFIG_DIR: string = path.join(os.homedir(), ".oneuptime");
const CONFIG_FILE: string = path.join(CONFIG_DIR, "config.json");

describe("UtilityCommands", () => {
  let consoleLogSpy: jest.SpyInstance;
  let exitSpy: jest.SpyInstance;

  beforeEach(() => {
    if (fs.existsSync(CONFIG_FILE)) {
      fs.unlinkSync(CONFIG_FILE);
    }
    consoleLogSpy = jest.spyOn(console, "log").mockImplementation(() => {});
    jest.spyOn(console, "error").mockImplementation(() => {});
    exitSpy = jest.spyOn(process, "exit").mockImplementation((() => {}) as any);
    delete process.env["ONEUPTIME_API_KEY"];
    delete process.env["ONEUPTIME_URL"];
  });

  afterEach(() => {
    jest.restoreAllMocks();
    delete process.env["ONEUPTIME_API_KEY"];
    delete process.env["ONEUPTIME_URL"];
  });

  function createProgram(): Command {
    const program: Command = new Command();
    program.exitOverride();
    program.configureOutput({
      writeOut: () => {},
      writeErr: () => {},
    });
    program
      .option("--api-key <key>", "API key")
      .option("--url <url>", "URL")
      .option("--context <name>", "Context");
    registerUtilityCommands(program);
    return program;
  }

  describe("version command", () => {
    it("should print version", async () => {
      const program: Command = createProgram();
      await program.parseAsync(["node", "test", "version"]);
      expect(consoleLogSpy).toHaveBeenCalled();
      // Should print a version string (either from package.json or fallback)
      const versionArg: string = consoleLogSpy.mock.calls[0][0];
      expect(typeof versionArg).toBe("string");
    });
  });

  describe("whoami command", () => {
    it("should show not authenticated when no credentials", async () => {
      const program: Command = createProgram();
      await program.parseAsync(["node", "test", "whoami"]);
      expect(consoleLogSpy).toHaveBeenCalled();
    });

    it("should show credentials from current context", async () => {
      ConfigManager.addContext({
        name: "test",
        apiUrl: "https://test.com",
        apiKey: "abcdefghijklm",
      });

      const program: Command = createProgram();
      await program.parseAsync(["node", "test", "whoami"]);

      expect(consoleLogSpy).toHaveBeenCalledWith("URL:     https://test.com");
      expect(consoleLogSpy).toHaveBeenCalledWith(
        expect.stringContaining("****"),
      );
      expect(consoleLogSpy).toHaveBeenCalledWith("Context: test");
    });

    it("should show the selected context instead of the current context", async () => {
      ConfigManager.addContext({
        name: "production",
        apiUrl: "https://prod.com",
        apiKey: "production-key",
      });
      ConfigManager.addContext({
        name: "staging",
        apiUrl: "https://staging.com",
        apiKey: "staging-key",
      });

      const program: Command = createProgram();
      await program.parseAsync([
        "node",
        "test",
        "--context",
        "staging",
        "whoami",
      ]);

      expect(consoleLogSpy).toHaveBeenCalledWith(
        "URL:     https://staging.com",
      );
      expect(consoleLogSpy).toHaveBeenCalledWith("Context: staging");
      expect(consoleLogSpy).not.toHaveBeenCalledWith("Context: production");
    });

    it("should not label env credentials as the current context", async () => {
      ConfigManager.addContext({
        name: "production",
        apiUrl: "https://prod.com",
        apiKey: "production-key",
      });
      process.env["ONEUPTIME_API_KEY"] = "env-key";
      process.env["ONEUPTIME_URL"] = "https://env.com";

      const program: Command = createProgram();
      await program.parseAsync(["node", "test", "whoami"]);

      expect(consoleLogSpy).toHaveBeenCalledWith("URL:     https://env.com");
      expect(consoleLogSpy).not.toHaveBeenCalledWith("Context: production");
    });

    it("should not label flag credentials as the selected context", async () => {
      ConfigManager.addContext({
        name: "staging",
        apiUrl: "https://staging.com",
        apiKey: "staging-key",
      });

      const program: Command = createProgram();
      await program.parseAsync([
        "node",
        "test",
        "--context",
        "staging",
        "--api-key",
        "flag-key",
        "--url",
        "https://flag.com",
        "whoami",
      ]);

      expect(consoleLogSpy).toHaveBeenCalledWith("URL:     https://flag.com");
      expect(consoleLogSpy).not.toHaveBeenCalledWith("Context: staging");
    });

    it("should mask short API keys", async () => {
      ConfigManager.addContext({
        name: "short",
        apiUrl: "https://s.com",
        apiKey: "abc",
      });

      const program: Command = createProgram();
      await program.parseAsync(["node", "test", "whoami"]);

      expect(consoleLogSpy).toHaveBeenCalledWith("API Key: ****");
    });

    it("should show credentials from env vars", async () => {
      process.env["ONEUPTIME_API_KEY"] = "env-key-long-enough";
      process.env["ONEUPTIME_URL"] = "https://env.com";

      const program: Command = createProgram();
      await program.parseAsync(["node", "test", "whoami"]);

      expect(consoleLogSpy).toHaveBeenCalledWith("URL:     https://env.com");
    });

    it("should handle whoami outer catch block", async () => {
      // Mock getCurrentContext to throw an unexpected error
      const spy: jest.SpyInstance = jest
        .spyOn(ConfigManager, "getCurrentContext")
        .mockImplementation(() => {
          throw new Error("Unexpected crash");
        });

      const program: Command = createProgram();
      await program.parseAsync(["node", "test", "whoami"]);

      expect(exitSpy).toHaveBeenCalledWith(1);
      spy.mockRestore();
    });

    it("should not show context line when no context exists", async () => {
      process.env["ONEUPTIME_API_KEY"] = "env-key-long-enough";
      process.env["ONEUPTIME_URL"] = "https://env.com";

      const program: Command = createProgram();
      await program.parseAsync(["node", "test", "whoami"]);

      // Should NOT have a "Context:" call since no context is set
      const contextCalls: any[][] = consoleLogSpy.mock.calls.filter(
        (call: any[]) => {
          return typeof call[0] === "string" && call[0].startsWith("Context:");
        },
      );
      expect(contextCalls).toHaveLength(0);
    });
  });

  describe("resources command", () => {
    it("should list all resources", async () => {
      /*
       * We need registerResourceCommands for discoverResources to work
       * but discoverResources is imported directly, so it should work
       */
      const program: Command = createProgram();
      await program.parseAsync(["node", "test", "resources", "-o", "table"]);

      expect(consoleLogSpy).toHaveBeenCalled();
      // Should show total count
      const lastCall: string =
        consoleLogSpy.mock.calls[consoleLogSpy.mock.calls.length - 1][0];
      expect(lastCall).toContain("Total:");
    });

    it("should filter by type", async () => {
      const program: Command = createProgram();
      await program.parseAsync([
        "node",
        "test",
        "resources",
        "--type",
        "database",
      ]);

      expect(consoleLogSpy).toHaveBeenCalled();
    });

    it("should show message when filter returns no results", async () => {
      const program: Command = createProgram();
      await program.parseAsync([
        "node",
        "test",
        "resources",
        "--type",
        "nonexistent",
      ]);

      expect(consoleLogSpy).toHaveBeenCalled();
    });

    it("filters resources case-insensitively with --search <term>", async () => {
      const program: Command = createProgram();
      await program.parseAsync([
        "node",
        "test",
        "resources",
        "--search",
        "ON-CALL",
        "--json",
      ]);

      const rows: Array<{
        name: string;
        singularName: string;
        pluralName: string;
        apiPath: string;
      }> = JSON.parse(consoleLogSpy.mock.calls[0][0]) as Array<{
        name: string;
        singularName: string;
        pluralName: string;
        apiPath: string;
      }>;
      expect(rows.length).toBeGreaterThan(0);
      expect(
        rows.some((row: { name: string }): boolean => {
          return row.name.includes("on-call");
        }),
      ).toBe(true);
      for (const row of rows) {
        const matches: boolean =
          row.name.toLowerCase().includes("on-call") ||
          row.singularName.toLowerCase().includes("on-call") ||
          row.pluralName.toLowerCase().includes("on-call") ||
          row.apiPath.toLowerCase().includes("on-call");
        expect(matches).toBe(true);
      }
    });

    it("returns an empty JSON array when --search matches nothing", async () => {
      const program: Command = createProgram();
      await program.parseAsync([
        "node",
        "test",
        "resources",
        "--search",
        "definitely-not-a-resource-xyz",
        "--json",
      ]);

      expect(JSON.parse(consoleLogSpy.mock.calls[0][0])).toEqual([]);
    });
  });

  describe("resources output format through the CLI entry point", () => {
    const originalIsTTY: boolean | undefined = process.stdout.isTTY;
    // Its operations are the API's for logs, and telemetry has no actions.
    const logResource: Record<string, unknown> = {
      name: "log",
      singularName: "Log",
      pluralName: "Logs",
      modelType: "analytics",
      apiPath: "/logs",
      operations: ["list", "get", "create", "update", "delete", "count"],
      actions: [],
    };

    function setStdoutIsTTY(value: boolean | undefined): void {
      Object.defineProperty(process.stdout, "isTTY", {
        value,
        writable: true,
        configurable: true,
      });
    }

    afterEach(() => {
      setStdoutIsTTY(originalIsTTY);
    });

    it.each([
      { argv: ["resources", "--type", "analytics", "-o", "json"], tty: true },
      {
        argv: ["--output", "json", "resources", "--type", "analytics"],
        tty: true,
      },
      { argv: ["resources", "--type", "analytics"], tty: false },
    ])(
      "prints JSON for $argv, tty=$tty",
      async ({ argv, tty }: { argv: string[]; tty: boolean }) => {
        setStdoutIsTTY(tty);

        await buildProgram().parseAsync(["node", "test", ...argv]);

        expect(consoleLogSpy).toHaveBeenCalledTimes(1);
        const rows: Array<Record<string, unknown>> = JSON.parse(
          consoleLogSpy.mock.calls[0][0],
        );
        expect(rows).toContainEqual(logResource);
        for (const row of rows) {
          expect(row["modelType"]).toBe("analytics");
        }
      },
    );

    it.each([
      { argv: ["resources", "--type", "analytics", "-o", "table"], tty: false },
      { argv: ["-o", "wide", "resources", "--type", "analytics"], tty: false },
      { argv: ["resources", "--type", "analytics"], tty: true },
    ])(
      "prints the table for $argv, tty=$tty",
      async ({ argv, tty }: { argv: string[]; tty: boolean }) => {
        setStdoutIsTTY(tty);

        await buildProgram().parseAsync(["node", "test", ...argv]);

        const table: string = consoleLogSpy.mock.calls[0][0];
        expect(table).toContain("─");
        expect(table).toContain("API Path");
        expect(table).toContain("/logs");
        const lastCall: string =
          consoleLogSpy.mock.calls[consoleLogSpy.mock.calls.length - 1][0];
        expect(lastCall).toContain("Total:");
      },
    );

    it("prints an empty JSON array when the filter matches nothing", async () => {
      setStdoutIsTTY(true);

      await buildProgram().parseAsync([
        "node",
        "test",
        "resources",
        "--type",
        "nonexistent",
        "-o",
        "json",
      ]);

      expect(consoleLogSpy).toHaveBeenCalledTimes(1);
      expect(JSON.parse(consoleLogSpy.mock.calls[0][0])).toEqual([]);
    });
  });
});
