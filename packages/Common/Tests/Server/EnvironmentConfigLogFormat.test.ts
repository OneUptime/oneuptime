import ConfigLogFormat from "../../Server/Types/ConfigLogFormat";
import ConfigLogLevel from "../../Server/Types/ConfigLogLevel";
import InstallationHealthUtil, {
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
} from "../../Types/InstallationHealth/InstallationHealth";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * LOG_FORMAT as people write it (#12829): `text`, the default, or `json`,
 * in any case. Any other value logs as text, and says so as an invalid
 * LOG_LEVEL does: under Environment configuration on the Health page, and
 * once at boot, through the logger.
 *
 * EnvironmentConfig reads process.env at module load, so every case sets
 * the environment, resets the module registry and imports afresh.
 */

interface EnvironmentConfigShape {
  LogFormat: ConfigLogFormat;
  getEnvironmentConfigWarnings: () => ReadonlyArray<{
    envVar: string;
    rawValue: string;
    fallbackValue: number | string | null;
    reason: string;
    message: string;
  }>;
}

interface LoggerShape {
  getLogFormat: () => ConfigLogFormat;
  getLogLevel: () => ConfigLogLevel;
  info: (message: unknown, attributes?: unknown) => void;
}

const originalEnv: NodeJS.ProcessEnv = { ...process.env };

function setLogFormat(value: string | undefined): void {
  if (value === undefined) {
    delete process.env["LOG_FORMAT"];
  } else {
    process.env["LOG_FORMAT"] = value;
  }
}

async function loadConfig(
  value: string | undefined,
): Promise<EnvironmentConfigShape> {
  setLogFormat(value);
  jest.resetModules();

  return (await import(
    "../../Server/EnvironmentConfig"
  )) as unknown as EnvironmentConfigShape;
}

// The real Logger, over the real EnvironmentConfig, as a process loads them.
function loadLogger(value: string | undefined): LoggerShape {
  setLogFormat(value);
  process.env["LOG_LEVEL"] = "INFO";
  jest.resetModules();

  return (
    jest.requireActual("../../Server/Utils/Logger") as { default: LoggerShape }
  ).default;
}

function logFormatWarnings(
  config: EnvironmentConfigShape,
): ReturnType<EnvironmentConfigShape["getEnvironmentConfigWarnings"]> {
  return config
    .getEnvironmentConfigWarnings()
    .filter((warning: { envVar: string }): boolean => {
      return warning.envVar === "LOG_FORMAT";
    });
}

let warnSpy: ReturnType<typeof jest.spyOn>;
let infoSpy: ReturnType<typeof jest.spyOn>;

beforeEach(() => {
  warnSpy = jest.spyOn(console, "warn").mockImplementation((): void => {});
  infoSpy = jest.spyOn(console, "info").mockImplementation((): void => {});
});

afterEach(() => {
  process.env = { ...originalEnv };
  jest.restoreAllMocks();
  jest.resetModules();
});

describe("EnvironmentConfig.LogFormat", () => {
  test.each([
    ["text", ConfigLogFormat.TEXT],
    ["Text", ConfigLogFormat.TEXT],
    ["json", ConfigLogFormat.JSON],
    [" JSON ", ConfigLogFormat.JSON],
    ["json\n", ConfigLogFormat.JSON],
  ])(
    "LOG_FORMAT=%p logs as %p, with no warning",
    async (value: string, format: ConfigLogFormat) => {
      const config: EnvironmentConfigShape = await loadConfig(value);

      expect(config.LogFormat).toBe(format);
      expect(logFormatWarnings(config)).toEqual([]);
    },
  );

  test("unset or empty, as docker compose passes it, logs as text without a warning", async () => {
    for (const value of [undefined, "", "   "]) {
      const config: EnvironmentConfigShape = await loadConfig(value);

      expect(config.LogFormat).toBe(ConfigLogFormat.TEXT);
      expect(logFormatWarnings(config)).toEqual([]);
    }
  });

  test("LOG_FORMAT=logfmt logs as text, and the warning names LOG_FORMAT and the value it ignored", async () => {
    const config: EnvironmentConfigShape = await loadConfig("logfmt");

    expect(config.LogFormat).toBe(ConfigLogFormat.TEXT);

    const warnings: ReturnType<
      EnvironmentConfigShape["getEnvironmentConfigWarnings"]
    > = logFormatWarnings(config);

    expect(warnings).toHaveLength(1);
    expect(warnings[0]).toMatchObject({
      envVar: "LOG_FORMAT",
      rawValue: "logfmt",
      fallbackValue: ConfigLogFormat.TEXT,
      reason: "expected one of text, json",
    });
    expect(warnings[0]!.message).toContain('LOG_FORMAT="logfmt"');
    expect(warnings[0]!.message).toContain("text");
  });

  test("the warning is not printed as the module loads: StartServer's replay is its one startup line", async () => {
    await loadConfig("logfmt");

    const printed: Array<string> = warnSpy.mock.calls.map(
      (call: Array<unknown>): string => {
        return String(call[0]);
      },
    );

    expect(
      printed.filter((line: string): boolean => {
        return line.includes("LOG_FORMAT");
      }),
    ).toEqual([]);
  });

  test("Admin Dashboard > Health lists LOG_FORMAT under Environment configuration", async () => {
    const config: EnvironmentConfigShape = await loadConfig("logfmt");

    // What AdminHealth hands the doctor as the runtimeConfig fact.
    const facts: Partial<InstallationHealthFacts> = {
      runtimeConfig: {
        invalidEnvVars: config
          .getEnvironmentConfigWarnings()
          .map((warning: { envVar: string }): string => {
            return warning.envVar;
          }),
      },
    };

    const finding: InstallationHealthFinding | undefined =
      InstallationHealthUtil.runtimeConfigFindings(
        facts as InstallationHealthFacts,
      ).find((candidate: InstallationHealthFinding): boolean => {
        return (
          candidate.id === InstallationHealthFindingId.InvalidEnvironmentConfig
        );
      });

    expect(finding).toBeDefined();
    expect(finding!.sentence).toContain("LOG_FORMAT");
  });
});

describe("Logger at the LOG_FORMAT people write", () => {
  function printedLine(logger: LoggerShape): string {
    infoSpy.mockClear();
    logger.info("Server started.");

    expect(infoSpy).toHaveBeenCalledTimes(1);

    return String(infoSpy.mock.calls[0]![0]);
  }

  test("LOG_FORMAT=json prints each record as one JSON object", () => {
    const logger: LoggerShape = loadLogger("json");

    expect(logger.getLogFormat()).toBe(ConfigLogFormat.JSON);
    expect(JSON.parse(printedLine(logger))).toMatchObject({
      level: "INFO",
      message: "Server started.",
    });
  });

  test.each([undefined, "", "text", "logfmt"])(
    "LOG_FORMAT=%p prints text: the time and the level, then the message",
    (value: string | undefined) => {
      const logger: LoggerShape = loadLogger(value);

      expect(logger.getLogFormat()).toBe(ConfigLogFormat.TEXT);
      expect(printedLine(logger)).toMatch(
        /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z INFO Server started\.$/,
      );
    },
  );

  test("the last guard: a format EnvironmentConfig did not read is text", () => {
    let logger: LoggerShape | undefined;

    process.env["LOG_LEVEL"] = "INFO";

    jest.isolateModules((): void => {
      jest.doMock("../../Server/EnvironmentConfig", () => {
        return {
          ...(jest.requireActual("../../Server/EnvironmentConfig") as Record<
            string,
            unknown
          >),
          LogFormat: "yaml",
        };
      });

      logger = (
        jest.requireActual("../../Server/Utils/Logger") as {
          default: LoggerShape;
        }
      ).default;
    });

    jest.dontMock("../../Server/EnvironmentConfig");

    expect(logger!.getLogFormat()).toBe(ConfigLogFormat.TEXT);
  });
});
