import { Command } from "commander";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as ConfigManager from "../Core/ConfigManager";
import { AdminDoctorResult } from "../Core/ApiClient";
import type {
  InstallationHealthAnswer,
  InstallationHealthCheck,
  InstallationHealthFinding,
  InstallationHealthLevel,
} from "Common/Types/InstallationHealth/InstallationHealth";

const mockExecuteApiRequest: jest.Mock = jest.fn();
const mockGetServerVersion: jest.Mock = jest.fn();
const mockGetAdminDoctorHealth: jest.Mock = jest.fn();

jest.mock("../Core/ApiClient", () => {
  return {
    ...jest.requireActual("../Core/ApiClient"),
    executeApiRequest: (...args: Array<unknown>): unknown => {
      return mockExecuteApiRequest(...args);
    },
    getServerVersion: (...args: Array<unknown>): unknown => {
      return mockGetServerVersion(...args);
    },
    getAdminDoctorHealth: (...args: Array<unknown>): unknown => {
      return mockGetAdminDoctorHealth(...args);
    },
  };
});

import { parseSinceDuration } from "../Commands/OperatorCommands";
import { readCliVersion } from "../Commands/UtilityCommands";
import { buildProgram } from "../Program";

const CONFIG_FILE: string = path.join(
  os.homedir(),
  ".oneuptime",
  "config.json",
);
const SERVICE_UUID: string = "11111111-2222-4333-8444-555555555555";

// The server's findings, as GET /api/admin/health/doctor answers them.
const POSTGRES_DOWN: InstallationHealthFinding = {
  id: "postgres",
  level: "fix" as InstallationHealthLevel,
  title: "PostgreSQL",
  words:
    "PostgreSQL does not answer, so OneUptime cannot read or save anything.",
  fix: "Check that PostgreSQL is running, and read its log for the reason.",
  values: {},
  adminPath: "/admin/health/postgres",
  guidePath: null,
  sentence:
    "PostgreSQL does not answer, so OneUptime cannot read or save anything.",
  fixSentence:
    "Check that PostgreSQL is running, and read its log for the reason.",
};

const UPDATE_AVAILABLE: InstallationHealthFinding = {
  id: "update-available",
  level: "warn" as InstallationHealthLevel,
  title: "Version",
  words: "This server runs OneUptime {{current}}. {{latest}} is out.",
  fix: "Back up, then update: npm run update on Docker Compose, helm upgrade on Kubernetes.",
  values: { current: "14.0.100", latest: "14.0.108" },
  adminPath: null,
  guidePath: "/docs/installation/upgrading",
  sentence: "This server runs OneUptime 14.0.100. 14.0.108 is out.",
  fixSentence:
    "Back up, then update: npm run update on Docker Compose, helm upgrade on Kubernetes.",
};

// What the server answers when its checks found these findings (InstallationHealthAnswer).
function doctorAnswered(
  findings: Array<InstallationHealthFinding>,
  more: Partial<InstallationHealthAnswer> = {},
): AdminDoctorResult {
  const answer: InstallationHealthAnswer = {
    findings: findings,
    checked: [
      "postgres",
      "clickhouse",
      "valkey",
      "migrations",
    ] as Array<InstallationHealthCheck>,
    unchecked: [],
    version: {
      current: "14.0.100",
      latest: "14.0.108",
      isUpdateAvailable: true,
      isUpdateCheckDisabled: false,
    },
    products: null,
    addressProof: null,
    checkedAt: "2026-12-04T10:00:00.000Z",
    ...more,
  };

  return { status: "ok", statusCode: 200, data: answer };
}

interface DoctorJsonFinding {
  id: string;
  level: string;
  title: string;
  sentence: string;
  fix: string | null;
  link: string | null;
}

interface DoctorJson {
  ok: boolean;
  cliVersion: string;
  checks: Array<{
    name: string;
    status: string;
    detail: string;
    findings?: Array<DoctorJsonFinding>;
    unchecked?: Array<{ check: string; title: string; sentence: string }>;
  }>;
}

describe("OperatorCommands", () => {
  let consoleLogSpy: jest.SpyInstance;
  let consoleErrorSpy: jest.SpyInstance;
  let exitSpy: jest.SpyInstance;
  const originalStdoutTTY: boolean | undefined = process.stdout.isTTY;

  function setStdoutIsTTY(value: boolean | undefined): void {
    Object.defineProperty(process.stdout, "isTTY", {
      value,
      writable: true,
      configurable: true,
    });
  }

  function createProgram(): Command {
    const program: Command = buildProgram();
    const silence: (cmd: Command) => void = (cmd: Command): void => {
      cmd.exitOverride();
      cmd.configureOutput({
        writeOut: () => {},
        writeErr: () => {},
      });
      cmd.commands.forEach(silence);
    };
    silence(program);
    return program;
  }

  beforeEach(() => {
    if (fs.existsSync(CONFIG_FILE)) {
      fs.unlinkSync(CONFIG_FILE);
    }
    delete process.env["ONEUPTIME_API_KEY"];
    delete process.env["ONEUPTIME_URL"];
    process.env["NO_COLOR"] = "1";
    mockExecuteApiRequest.mockReset();
    mockGetServerVersion.mockReset();
    mockGetAdminDoctorHealth.mockReset();
    consoleLogSpy = jest.spyOn(console, "log").mockImplementation(() => {});
    consoleErrorSpy = jest.spyOn(console, "error").mockImplementation(() => {});
    exitSpy = jest.spyOn(process, "exit").mockImplementation((() => {}) as any);
  });

  afterEach(() => {
    delete process.env["ONEUPTIME_API_KEY"];
    delete process.env["ONEUPTIME_URL"];
    delete process.env["NO_COLOR"];
    setStdoutIsTTY(originalStdoutTTY);
    jest.restoreAllMocks();
  });

  describe("parseSinceDuration", () => {
    const fixedNow: Date = new Date("2026-11-29T12:00:00.000Z");

    it.each([
      ["30s", "2026-11-29T11:59:30.000Z"],
      ["15m", "2026-11-29T11:45:00.000Z"],
      ["2h", "2026-11-29T10:00:00.000Z"],
      ["7d", "2026-11-22T12:00:00.000Z"],
      ["2026-11-28T00:00:00.000Z", "2026-11-28T00:00:00.000Z"],
    ])("parses %s as %s", (input: string, expectedIso: string) => {
      expect(parseSinceDuration(input, fixedNow).toISOString()).toBe(
        expectedIso,
      );
    });

    it("throws on invalid duration text", () => {
      expect(() => {
        parseSinceDuration("not-a-duration", fixedNow);
      }).toThrow(/Invalid --since value/);
    });
  });

  describe("oneuptime doctor", () => {
    it("reports all checks passing in JSON when credentials, reachability, version, auth, and admin doctor succeed", async () => {
      ConfigManager.addContext({
        name: "prod",
        apiUrl: "https://oneuptime.example.com",
        apiKey: "sk-valid-key-0123456789",
      });
      ConfigManager.setCurrentContext("prod");

      const cliVersion: string = readCliVersion();
      mockGetServerVersion.mockResolvedValueOnce(cliVersion);
      mockExecuteApiRequest.mockResolvedValueOnce({
        data: [{ _id: "proj-1", name: "Core Platform" }],
      });
      mockGetAdminDoctorHealth.mockResolvedValueOnce(doctorAnswered([]));

      const program: Command = createProgram();
      await program.parseAsync(["node", "test", "doctor", "--json"]);

      expect(exitSpy).not.toHaveBeenCalled();
      const output: DoctorJson = JSON.parse(consoleLogSpy.mock.calls[0][0]);

      expect(output.ok).toBe(true);
      expect(output.cliVersion).toBe(cliVersion);
      expect(
        output.checks.every((check: { status: string }): boolean => {
          return check.status === "pass";
        }),
      ).toBe(true);
      expect(
        output.checks.find((check: { name: string }): boolean => {
          return check.name === "server-health";
        }),
      ).toEqual({
        name: "server-health",
        status: "pass",
        detail: "The server found nothing wrong in its 4 checks.",
        findings: [],
        unchecked: [],
      });
    });

    describe("server-health: what the server's own checks found (#12810)", () => {
      beforeEach(() => {
        process.env["ONEUPTIME_API_KEY"] = "sk-master-key-0123456789";
        process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com/";
        mockGetServerVersion.mockResolvedValueOnce(readCliVersion());
        mockExecuteApiRequest.mockResolvedValueOnce({
          data: [{ _id: "proj-1", name: "Core Platform" }],
        });
      });

      const serverHealthOf: (output: DoctorJson) => DoctorJson["checks"][0] = (
        output: DoctorJson,
      ): DoctorJson["checks"][0] => {
        const check: DoctorJson["checks"][0] | undefined = output.checks.find(
          (entry: { name: string }): boolean => {
            return entry.name === "server-health";
          },
        );

        if (!check) {
          throw new Error("no server-health check");
        }

        return check;
      };

      it("fails, lists the finding with its id and fix in --json, and exits 1 when a finding is to fix", async () => {
        mockGetAdminDoctorHealth.mockResolvedValueOnce(
          doctorAnswered([POSTGRES_DOWN, UPDATE_AVAILABLE]),
        );

        const program: Command = createProgram();
        await program.parseAsync(["node", "test", "doctor", "--json"]);

        expect(exitSpy).toHaveBeenCalledWith(1);
        const output: DoctorJson = JSON.parse(consoleLogSpy.mock.calls[0][0]);

        expect(output.ok).toBe(false);
        expect(serverHealthOf(output)).toEqual({
          name: "server-health",
          status: "fail",
          detail: "The server reports 1 finding to fix and 1 worth a look.",
          findings: [
            {
              id: "postgres",
              level: "fix",
              title: "PostgreSQL",
              sentence:
                "PostgreSQL does not answer, so OneUptime cannot read or save anything.",
              fix: "Check that PostgreSQL is running, and read its log for the reason.",
              link: "https://oneuptime.example.com/admin/health/postgres",
            },
            {
              id: "update-available",
              level: "warn",
              title: "Version",
              sentence: "This server runs OneUptime 14.0.100. 14.0.108 is out.",
              fix: "Back up, then update: npm run update on Docker Compose, helm upgrade on Kubernetes.",
              link: "https://oneuptime.com/docs/installation/upgrading",
            },
          ],
          unchecked: [],
        });
      });

      it("prints each finding and its fix under server-health", async () => {
        mockGetAdminDoctorHealth.mockResolvedValueOnce(
          doctorAnswered([POSTGRES_DOWN]),
        );

        const program: Command = createProgram();
        await program.parseAsync(["node", "test", "doctor"]);

        expect(exitSpy).toHaveBeenCalledWith(1);
        const printed: Array<string> = consoleLogSpy.mock.calls.map(
          (call: Array<unknown>): string => {
            return String(call[0]);
          },
        );
        const at: number = printed.indexOf(
          "[FAIL] server-health: The server reports 1 finding to fix.",
        );

        expect(at).not.toBe(-1);
        expect(printed.slice(at + 1, at + 3)).toEqual([
          "    To fix: PostgreSQL: PostgreSQL does not answer, so OneUptime cannot read or save anything.",
          "      Fix: Check that PostgreSQL is running, and read its log for the reason. https://oneuptime.example.com/admin/health/postgres",
        ]);
      });

      it("warns without failing when a finding is only worth a look", async () => {
        mockGetAdminDoctorHealth.mockResolvedValueOnce(
          doctorAnswered([UPDATE_AVAILABLE]),
        );

        const program: Command = createProgram();
        await program.parseAsync(["node", "test", "doctor", "--json"]);

        expect(exitSpy).not.toHaveBeenCalled();
        const output: DoctorJson = JSON.parse(consoleLogSpy.mock.calls[0][0]);

        expect(output.ok).toBe(true);
        expect(serverHealthOf(output).status).toBe("warn");
        expect(serverHealthOf(output).detail).toBe(
          "The server reports 1 finding worth a look.",
        );
      });

      it("warns, rather than passing, when a check of the server's could not run", async () => {
        mockGetAdminDoctorHealth.mockResolvedValueOnce(
          doctorAnswered([], {
            checked: ["postgres", "valkey"] as Array<InstallationHealthCheck>,
            unchecked: [
              {
                check: "clickhouse-disk" as InstallationHealthCheck,
                title: "ClickHouse disk",
                words:
                  "Could not be checked, as {{datastore}} does not answer.",
                values: { datastore: "ClickHouse" },
                sentence:
                  "Could not be checked, as ClickHouse does not answer.",
              },
            ],
          }),
        );

        const program: Command = createProgram();
        await program.parseAsync(["node", "test", "doctor", "--json"]);

        expect(exitSpy).not.toHaveBeenCalled();
        const output: DoctorJson = JSON.parse(consoleLogSpy.mock.calls[0][0]);

        expect(serverHealthOf(output)).toEqual({
          name: "server-health",
          status: "warn",
          detail:
            "Nothing wrong found in 2 of the server's 3 checks; 1 could not run.",
          findings: [],
          unchecked: [
            {
              check: "clickhouse-disk",
              title: "ClickHouse disk",
              sentence: "Could not be checked, as ClickHouse does not answer.",
            },
          ],
        });
      });

      it("warns, rather than passing, when the answer has no findings to read", async () => {
        // A body the server never sends, as a proxy in front of it might.
        mockGetAdminDoctorHealth.mockResolvedValueOnce({
          status: "ok",
          statusCode: 200,
          data: { status: "healthy" },
        } as unknown as AdminDoctorResult);

        const program: Command = createProgram();
        await program.parseAsync(["node", "test", "doctor", "--json"]);

        const output: DoctorJson = JSON.parse(consoleLogSpy.mock.calls[0][0]);

        expect(serverHealthOf(output).status).toBe("warn");
        expect(serverHealthOf(output).detail).toContain(
          "cannot tell how OneUptime is",
        );
      });
    });

    it("marks version mismatch as warn and 403 admin doctor as skip without failing", async () => {
      process.env["ONEUPTIME_API_KEY"] = "sk-valid-key-0123456789";
      process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";

      mockGetServerVersion.mockResolvedValueOnce("99.99.99");
      mockExecuteApiRequest.mockResolvedValueOnce({
        data: [{ _id: "proj-1", name: "Acme" }],
      });
      mockGetAdminDoctorHealth.mockResolvedValueOnce({
        status: "skipped",
        statusCode: 403,
        message: "Forbidden",
      } as AdminDoctorResult);

      const program: Command = createProgram();
      await program.parseAsync(["node", "test", "doctor", "--json"]);

      expect(exitSpy).not.toHaveBeenCalled();
      const output: {
        ok: boolean;
        checks: Array<{ name: string; status: string }>;
      } = JSON.parse(consoleLogSpy.mock.calls[0][0]);

      expect(output.ok).toBe(true);
      const byName: Record<string, string> = Object.fromEntries(
        output.checks.map((c: { name: string; status: string }) => {
          return [c.name, c.status];
        }),
      );
      expect(byName["version"]).toBe("warn");
      expect(byName["server-health"]).toBe("skip");
    });

    it("exits with code 2 when authentication fails", async () => {
      process.env["ONEUPTIME_API_KEY"] = "sk-bad-key-0123456789";
      process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";

      mockGetServerVersion.mockResolvedValueOnce(readCliVersion());
      mockExecuteApiRequest.mockRejectedValueOnce(
        new Error("API error (401): Invalid API Key"),
      );

      const program: Command = createProgram();
      await program.parseAsync(["node", "test", "doctor", "--json"]);

      expect(exitSpy).toHaveBeenCalledWith(2);
      const output: {
        ok: boolean;
        checks: Array<{ name: string; status: string }>;
      } = JSON.parse(consoleLogSpy.mock.calls[0][0]);
      expect(output.ok).toBe(false);
      expect(
        output.checks.find((c: { name: string }) => {
          return c.name === "authentication";
        })?.status,
      ).toBe("fail");
    });

    it("fails cleanly with exit code 2 when no credentials are configured", async () => {
      const program: Command = createProgram();
      await program.parseAsync(["node", "test", "doctor", "--json"]);

      expect(exitSpy).toHaveBeenCalledWith(2);
      const output: { ok: boolean } = JSON.parse(
        consoleLogSpy.mock.calls[0][0],
      );
      expect(output.ok).toBe(false);
    });
  });

  describe("oneuptime logs", () => {
    beforeEach(() => {
      process.env["ONEUPTIME_API_KEY"] = "sk-test-key-0123456789";
      process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
    });

    it("queries /logs with service name resolution, normalized severity, search, since, and limit", async () => {
      setStdoutIsTTY(true);
      mockExecuteApiRequest
        .mockResolvedValueOnce({
          data: [{ _id: SERVICE_UUID, name: "Checkout" }],
        })
        .mockResolvedValueOnce({
          data: [
            {
              time: "2026-11-29T12:00:02.000Z",
              severityText: "Error",
              primaryEntityId: SERVICE_UUID,
              body: "timeout connecting to payment gateway",
            },
            {
              time: "2026-11-29T12:00:01.000Z",
              severityText: "Error",
              primaryEntityId: SERVICE_UUID,
              body: "retrying checkout call",
            },
          ],
        });

      const program: Command = createProgram();
      await program.parseAsync([
        "node",
        "test",
        "logs",
        "--service",
        "checkout",
        "--severity",
        "err",
        "--since",
        "15m",
        "--search",
        "checkout",
        "--limit",
        "25",
      ]);

      expect(mockExecuteApiRequest).toHaveBeenCalledTimes(2);
      expect(mockExecuteApiRequest.mock.calls[0][0]).toEqual(
        expect.objectContaining({
          apiPath: "/service",
          operation: "list",
        }),
      );
      expect(mockExecuteApiRequest.mock.calls[1][0]).toEqual(
        expect.objectContaining({
          apiPath: "/logs",
          operation: "list",
          limit: 25,
          sort: { time: "DESC" },
          query: expect.objectContaining({
            primaryEntityId: SERVICE_UUID,
            severityText: "Error",
            body: { _type: "Search", value: "checkout" },
          }),
        }),
      );
      // Oldest first in terminal display
      expect(consoleLogSpy.mock.calls[0][0]).toContain(
        "retrying checkout call",
      );
      expect(consoleLogSpy.mock.calls[1][0]).toContain("Checkout");
    });

    it("uses a UUID passed to --service directly without an extra /service lookup", async () => {
      mockExecuteApiRequest.mockResolvedValueOnce({ data: [] });

      const program: Command = createProgram();
      await program.parseAsync([
        "node",
        "test",
        "logs",
        "--service",
        SERVICE_UUID,
        "--json",
      ]);

      expect(mockExecuteApiRequest).toHaveBeenCalledTimes(1);
      expect(mockExecuteApiRequest.mock.calls[0][0].apiPath).toBe("/logs");
      expect(
        mockExecuteApiRequest.mock.calls[0][0].query["primaryEntityId"],
      ).toBe(SERVICE_UUID);
      expect(JSON.parse(consoleLogSpy.mock.calls[0][0])).toEqual([]);
    });

    it("rejects invalid severity values before calling the API", async () => {
      const program: Command = createProgram();
      await program.parseAsync(["node", "test", "logs", "--severity", "bogus"]);

      expect(mockExecuteApiRequest).not.toHaveBeenCalled();
      expect(exitSpy).toHaveBeenCalledWith(1);
      expect(consoleErrorSpy.mock.calls[0][0]).toContain("Invalid --severity");
    });

    it("polls and deduplicates entries in --follow mode until SIGINT", async () => {
      mockExecuteApiRequest
        .mockResolvedValueOnce({
          data: [
            {
              time: "2026-11-29T12:00:01.000Z",
              timeUnixNano: "1001",
              severityText: "Information",
              primaryEntityId: SERVICE_UUID,
              body: "first line",
            },
          ],
        })
        .mockResolvedValueOnce({
          data: [
            {
              time: "2026-11-29T12:00:02.000Z",
              timeUnixNano: "1002",
              severityText: "Error",
              primaryEntityId: SERVICE_UUID,
              body: "second line",
            },
            {
              time: "2026-11-29T12:00:01.000Z",
              timeUnixNano: "1001",
              severityText: "Information",
              primaryEntityId: SERVICE_UUID,
              body: "first line",
            },
          ],
        });

      const program: Command = createProgram();
      const runPromise: Promise<Command> = program.parseAsync([
        "node",
        "test",
        "logs",
        "--follow",
        "--interval",
        "0.02",
        "--json",
      ]);

      await new Promise<void>((resolve: () => void) => {
        setTimeout(() => {
          process.emit("SIGINT");
          resolve();
        }, 60);
      });

      await runPromise;

      const emittedBodies: Array<string> = consoleLogSpy.mock.calls.map(
        (call: Array<unknown>): string => {
          return (JSON.parse(String(call[0])) as { body: string }).body;
        },
      );
      expect(emittedBodies).toEqual(["first line", "second line"]);
    });
  });

  describe("oneuptime completion", () => {
    it.each([
      ["bash", "_oneuptime_completions"],
      ["zsh", "#compdef oneuptime"],
      ["fish", "complete -c oneuptime"],
      ["powershell", "Register-ArgumentCompleter"],
    ])(
      "generates a %s completion script including core, resource, action, and dynamic context completions",
      async (shell: string, expectedSnippet: string) => {
        const program: Command = createProgram();
        await program.parseAsync(["node", "test", "completion", shell]);

        expect(exitSpy).not.toHaveBeenCalled();
        const script: string = String(consoleLogSpy.mock.calls[0][0]);
        expect(script).toContain(expectedSnippet);
        expect(script).toContain("doctor");
        expect(script).toContain("logs");
        expect(script).toContain("incident");
        expect(script).toContain("acknowledge");
        expect(script).toContain("resolve");
        expect(script).toContain("add-note");
        expect(script).toContain("yaml");
        expect(script).toContain("config.json");
      },
    );

    it("removes the Fish 40-resource cap by using a helper condition covering every resource", async () => {
      const program: Command = createProgram();
      await program.parseAsync(["node", "test", "completion", "fish"]);

      const script: string = String(consoleLogSpy.mock.calls[0][0]);
      expect(script).toContain("function __oneuptime_using_resource");
      expect(script).toContain("function __oneuptime_contexts");
      // Resources far past alphabetical index 40 are registered and supported
      expect(script).toContain(
        'complete -c oneuptime -n "__fish_use_subcommand" -a "workflow"',
      );
      expect(script).toContain(
        'complete -c oneuptime -n "__oneuptime_using_resource" -a "list"',
      );
      expect(script).toContain(
        'complete -c oneuptime -n "__fish_seen_subcommand_from incident; and __oneuptime_needs_subcommand" -a "acknowledge"',
      );
      expect(script).toContain(
        'complete -c oneuptime -n "__fish_seen_subcommand_from scheduled-maintenance-event; and __oneuptime_needs_subcommand" -a "start"',
      );
    });

    it("outputs structured JSON when --json is passed", async () => {
      const program: Command = createProgram();
      await program.parseAsync([
        "node",
        "test",
        "completion",
        "bash",
        "--json",
      ]);

      const parsed: { shell: string; script: string } = JSON.parse(
        String(consoleLogSpy.mock.calls[0][0]),
      );
      expect(parsed.shell).toBe("bash");
      expect(parsed.script).toContain("_oneuptime_completions");
    });

    it("outputs YAML when -o yaml is passed to doctor", async () => {
      process.env["ONEUPTIME_API_KEY"] = "sk-valid-key-0123456789";
      process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";

      mockGetServerVersion.mockResolvedValueOnce(readCliVersion());
      mockExecuteApiRequest.mockResolvedValueOnce({
        data: [{ _id: "proj-1", name: "Acme" }],
      });
      mockGetAdminDoctorHealth.mockResolvedValueOnce(doctorAnswered([]));

      const program: Command = createProgram();
      await program.parseAsync(["node", "test", "doctor", "-o", "yaml"]);

      expect(exitSpy).not.toHaveBeenCalled();
      const yamlOut: string = String(consoleLogSpy.mock.calls[0][0]);
      expect(yamlOut).toContain("ok: true");
      expect(yamlOut).toContain("checks:");
    });

    it("rejects unsupported shells with exit code 1", async () => {
      const program: Command = createProgram();
      await program.parseAsync(["node", "test", "completion", "tcsh"]);

      expect(exitSpy).toHaveBeenCalledWith(1);
      expect(consoleErrorSpy.mock.calls[0][0]).toContain("Unsupported shell");
    });
  });
});
