import ConfigLogLevel, {
  CONFIG_LOG_LEVELS,
  isConfigLogLevelEnabled,
  moreVerboseConfigLogLevel,
  parseConfigLogLevel,
} from "../../Server/Types/ConfigLogLevel";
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
 * LOG_LEVEL as people write it (#12873). The raw value used to be cast to
 * ConfigLogLevel, and every Logger method compared it with the upper-case
 * names, so `debug`, `Info` or a trailing space matched none of them and
 * turned off every line - errors, and the uncaught exceptions Process.ts
 * logs, included - as if OFF had been chosen.
 *
 * EnvironmentConfig reads process.env at module load, so every case sets
 * the environment, resets the module registry and imports afresh.
 */

interface EnvironmentConfigShape {
  LogLevel: ConfigLogLevel;
  getEnvironmentConfigWarnings: () => ReadonlyArray<{
    envVar: string;
    rawValue: string;
    fallbackValue: number | string | null;
    reason: string;
    message: string;
  }>;
}

interface LoggerShape {
  getLogLevel: () => ConfigLogLevel;
  isLevelEnabled: (level: ConfigLogLevel) => boolean;
  error: (message: unknown, attributes?: unknown) => void;
  warn: (message: unknown, attributes?: unknown) => void;
  info: (message: unknown, attributes?: unknown) => void;
  debug: (message: unknown, attributes?: unknown) => void;
}

const originalEnv: NodeJS.ProcessEnv = { ...process.env };

function setLogLevel(value: string | undefined): void {
  if (value === undefined) {
    delete process.env["LOG_LEVEL"];
  } else {
    process.env["LOG_LEVEL"] = value;
  }
}

async function loadConfig(
  value: string | undefined,
): Promise<EnvironmentConfigShape> {
  setLogLevel(value);
  jest.resetModules();

  return (await import(
    "../../Server/EnvironmentConfig"
  )) as unknown as EnvironmentConfigShape;
}

// The real Logger, over the real EnvironmentConfig, as a process loads them.
function loadLogger(value: string | undefined): LoggerShape {
  setLogLevel(value);
  jest.resetModules();

  return (
    jest.requireActual("../../Server/Utils/Logger") as { default: LoggerShape }
  ).default;
}

function logLevelWarnings(
  config: EnvironmentConfigShape,
): ReturnType<EnvironmentConfigShape["getEnvironmentConfigWarnings"]> {
  return config
    .getEnvironmentConfigWarnings()
    .filter((warning: { envVar: string }): boolean => {
      return warning.envVar === "LOG_LEVEL";
    });
}

let warnSpy: ReturnType<typeof jest.spyOn>;

beforeEach(() => {
  warnSpy = jest.spyOn(console, "warn").mockImplementation((): void => {});
});

afterEach(() => {
  process.env = { ...originalEnv };
  jest.restoreAllMocks();
  jest.resetModules();
});

describe("parseConfigLogLevel", () => {
  test.each([
    ["DEBUG", ConfigLogLevel.DEBUG],
    ["debug", ConfigLogLevel.DEBUG],
    ["Debug", ConfigLogLevel.DEBUG],
    ["Info", ConfigLogLevel.INFO],
    [" WARN ", ConfigLogLevel.WARN],
    ["warning", ConfigLogLevel.WARN],
    ["WARNING", ConfigLogLevel.WARN],
    ["error\n", ConfigLogLevel.ERROR],
    ["off", ConfigLogLevel.OFF],
  ])("%p is %p", (value: string, level: ConfigLogLevel) => {
    expect(parseConfigLogLevel(value)).toBe(level);
  });

  test.each(["verbose", "trace", "", "   ", "INFO DEBUG", "warnings", "0"])(
    "%p names no level",
    (value: string) => {
      expect(parseConfigLogLevel(value)).toBeNull();
    },
  );

  test("nothing at all names no level", () => {
    expect(parseConfigLogLevel(undefined)).toBeNull();
    expect(parseConfigLogLevel(null)).toBeNull();
  });

  test("every level the chart and config.example.env name is read back as itself", () => {
    for (const level of CONFIG_LOG_LEVELS) {
      expect(parseConfigLogLevel(level)).toBe(level);
      expect(parseConfigLogLevel(level.toLowerCase())).toBe(level);
    }
  });
});

describe("isConfigLogLevelEnabled and moreVerboseConfigLogLevel", () => {
  test("a line is written at its own level and at every level that logs more", () => {
    expect(
      isConfigLogLevelEnabled(ConfigLogLevel.DEBUG, ConfigLogLevel.DEBUG),
    ).toBe(true);
    expect(
      isConfigLogLevelEnabled(ConfigLogLevel.INFO, ConfigLogLevel.DEBUG),
    ).toBe(false);
    expect(
      isConfigLogLevelEnabled(ConfigLogLevel.WARN, ConfigLogLevel.INFO),
    ).toBe(false);
    expect(
      isConfigLogLevelEnabled(ConfigLogLevel.WARN, ConfigLogLevel.ERROR),
    ).toBe(true);
    expect(
      isConfigLogLevelEnabled(ConfigLogLevel.ERROR, ConfigLogLevel.ERROR),
    ).toBe(true);
  });

  test("nothing is written at OFF, and an OFF line never is", () => {
    for (const level of CONFIG_LOG_LEVELS) {
      expect(isConfigLogLevelEnabled(ConfigLogLevel.OFF, level)).toBe(false);
      expect(isConfigLogLevelEnabled(level, ConfigLogLevel.OFF)).toBe(false);
    }
  });

  test("a level the enum does not name enables nothing", () => {
    expect(
      isConfigLogLevelEnabled("debug" as ConfigLogLevel, ConfigLogLevel.ERROR),
    ).toBe(false);
  });

  test("the more verbose of two levels", () => {
    expect(
      moreVerboseConfigLogLevel(ConfigLogLevel.INFO, ConfigLogLevel.DEBUG),
    ).toBe(ConfigLogLevel.DEBUG);
    expect(
      moreVerboseConfigLogLevel(ConfigLogLevel.ERROR, ConfigLogLevel.WARN),
    ).toBe(ConfigLogLevel.WARN);
    expect(
      moreVerboseConfigLogLevel(ConfigLogLevel.INFO, ConfigLogLevel.ERROR),
    ).toBe(ConfigLogLevel.INFO);
  });
});

describe("EnvironmentConfig.LogLevel", () => {
  test.each([
    ["debug", ConfigLogLevel.DEBUG],
    ["Info", ConfigLogLevel.INFO],
    [" WARN ", ConfigLogLevel.WARN],
    ["warning", ConfigLogLevel.WARN],
    ["ERROR", ConfigLogLevel.ERROR],
    ["Off", ConfigLogLevel.OFF],
  ])(
    "LOG_LEVEL=%p logs at %p, with no warning",
    async (value: string, level: ConfigLogLevel) => {
      const config: EnvironmentConfigShape = await loadConfig(value);

      expect(config.LogLevel).toBe(level);
      expect(logLevelWarnings(config)).toEqual([]);
    },
  );

  test("unset or empty, as docker compose passes it, logs at INFO without a warning", async () => {
    for (const value of [undefined, "", "   "]) {
      const config: EnvironmentConfigShape = await loadConfig(value);

      expect(config.LogLevel).toBe(ConfigLogLevel.INFO);
      expect(logLevelWarnings(config)).toEqual([]);
    }
  });

  test("LOG_LEVEL=verbose logs at INFO, and the warning names LOG_LEVEL and the value it ignored", async () => {
    const config: EnvironmentConfigShape = await loadConfig("verbose");

    expect(config.LogLevel).toBe(ConfigLogLevel.INFO);

    const warnings: ReturnType<
      EnvironmentConfigShape["getEnvironmentConfigWarnings"]
    > = logLevelWarnings(config);

    expect(warnings).toHaveLength(1);
    expect(warnings[0]).toMatchObject({
      envVar: "LOG_LEVEL",
      rawValue: "verbose",
      fallbackValue: ConfigLogLevel.INFO,
      reason: "expected one of DEBUG, INFO, WARN, ERROR, OFF",
    });
    expect(warnings[0]!.message).toContain('LOG_LEVEL="verbose"');
    expect(warnings[0]!.message).toContain("INFO");
  });

  test("the warning is not printed as the module loads: StartServer's replay is its one startup line", async () => {
    await loadConfig("verbose");

    const printed: Array<string> = warnSpy.mock.calls.map(
      (call: Array<unknown>): string => {
        return String(call[0]);
      },
    );

    expect(
      printed.filter((line: string): boolean => {
        return line.includes("LOG_LEVEL");
      }),
    ).toEqual([]);
  });

  test("Admin Dashboard > Health lists LOG_LEVEL under Environment configuration", async () => {
    const config: EnvironmentConfigShape = await loadConfig("verbose");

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
    expect(finding!.sentence).toContain("LOG_LEVEL");
  });
});

describe("Logger at the LOG_LEVEL people write", () => {
  let errorSpy: ReturnType<typeof jest.spyOn>;
  let infoSpy: ReturnType<typeof jest.spyOn>;
  let debugSpy: ReturnType<typeof jest.spyOn>;

  beforeEach(() => {
    errorSpy = jest.spyOn(console, "error").mockImplementation((): void => {});
    infoSpy = jest.spyOn(console, "info").mockImplementation((): void => {});
    debugSpy = jest.spyOn(console, "debug").mockImplementation((): void => {});
  });

  test.each([
    ["debug", ConfigLogLevel.DEBUG],
    ["Info", ConfigLogLevel.INFO],
    [" WARN ", ConfigLogLevel.WARN],
  ])("LOG_LEVEL=%p logs at %p", (value: string, level: ConfigLogLevel) => {
    const logger: LoggerShape = loadLogger(value);

    expect(logger.getLogLevel()).toBe(level);

    for (const candidate of CONFIG_LOG_LEVELS) {
      expect(logger.isLevelEnabled(candidate)).toBe(
        isConfigLogLevelEnabled(level, candidate),
      );
    }
  });

  test("LOG_LEVEL=debug writes debug lines and errors, where it used to write nothing at all", () => {
    const logger: LoggerShape = loadLogger("debug");

    logger.debug("a debug line");
    logger.error("an error line");

    expect(debugSpy).toHaveBeenCalledTimes(1);
    expect(errorSpy).toHaveBeenCalledTimes(1);
  });

  test("LOG_LEVEL=verbose logs at INFO", () => {
    const logger: LoggerShape = loadLogger("verbose");

    expect(logger.getLogLevel()).toBe(ConfigLogLevel.INFO);

    logger.info("an info line");
    logger.debug("a debug line");

    expect(infoSpy).toHaveBeenCalledTimes(1);
    expect(debugSpy).not.toHaveBeenCalled();
  });

  test("the last guard: a level EnvironmentConfig did not read is INFO, never OFF", () => {
    let logger: LoggerShape | undefined;

    jest.isolateModules((): void => {
      jest.doMock("../../Server/EnvironmentConfig", () => {
        return {
          ...(jest.requireActual("../../Server/EnvironmentConfig") as Record<
            string,
            unknown
          >),
          LogLevel: "verbose",
        };
      });

      logger = (
        jest.requireActual("../../Server/Utils/Logger") as {
          default: LoggerShape;
        }
      ).default;
    });

    jest.dontMock("../../Server/EnvironmentConfig");

    expect(logger!.getLogLevel()).toBe(ConfigLogLevel.INFO);
    expect(logger!.isLevelEnabled(ConfigLogLevel.ERROR)).toBe(true);
  });

  test("OFF still turns every line off", () => {
    const logger: LoggerShape = loadLogger("OFF");

    logger.error("an error line");
    logger.info("an info line");

    expect(errorSpy).not.toHaveBeenCalled();
    expect(infoSpy).not.toHaveBeenCalled();
  });
});
