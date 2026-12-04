import ConfigLogLevel from "../../../Server/Types/ConfigLogLevel";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * Server/Utils/Process.ts, which StartServer loads in the app, the worker,
 * the probes and the Runner: a crash of the process is written to stderr at
 * every LOG_LEVEL but OFF (#12873). A LOG_LEVEL the logger could not read
 * used to turn these lines off with every other one, so a process that
 * crashed said nothing at all.
 *
 * Process.ts hands both to ProcessFaults (#12922): an uncaught exception
 * also starts the graceful shutdown that ends the process with code 1, so
 * these tests stand in for that shutdown, its deadline's timer and the exit
 * code it sets. ProcessFaults.test.ts tests the exit itself.
 */

type Listener = (...args: Array<unknown>) => void;

interface LoggerShape {
  getLogLevel: () => ConfigLogLevel;
}

interface GracefulShutdownShape {
  shutdown: (...args: Array<unknown>) => Promise<void>;
}

interface Loaded {
  logger: LoggerShape;
  shutdown: ReturnType<typeof jest.spyOn>;
  uncaughtException: Listener;
  unhandledRejection: Listener;
}

const added: Array<{ event: string; listener: Listener }> = [];

// Process.ts as a process loads it: its listeners, and the logger it writes to.
function loadProcess(level: ConfigLogLevel): Loaded {
  const before: Record<string, Array<Listener>> = {
    uncaughtException: process.listeners(
      "uncaughtException",
    ) as Array<Listener>,
    unhandledRejection: process.listeners(
      "unhandledRejection",
    ) as Array<Listener>,
    exit: process.listeners("exit") as Array<Listener>,
  };

  let logger: LoggerShape | undefined;
  let shutdown: ReturnType<typeof jest.spyOn> | undefined;

  jest.isolateModules((): void => {
    logger = (
      jest.requireActual("../../../Server/Utils/Logger") as {
        default: LoggerShape;
      }
    ).default;
    jest.spyOn(logger, "getLogLevel").mockReturnValue(level);
    // The shutdown an uncaught exception starts, which would end Jest too.
    shutdown = jest
      .spyOn(
        (
          jest.requireActual("../../../Server/Utils/GracefulShutdown") as {
            default: GracefulShutdownShape;
          }
        ).default,
        "shutdown",
      )
      .mockResolvedValue(undefined);
    jest.requireActual("../../../Server/Utils/Process");
  });

  const addedOf: (event: string) => Listener = (event: string): Listener => {
    const listener: Listener | undefined = (
      process.listeners(event as "exit") as Array<Listener>
    ).find((candidate: Listener): boolean => {
      return !before[event]!.includes(candidate);
    });

    if (!listener) {
      throw new Error(`Process.ts added no ${event} listener`);
    }

    added.push({ event, listener });

    return listener;
  };

  addedOf("exit");

  return {
    logger: logger!,
    shutdown: shutdown!,
    uncaughtException: addedOf("uncaughtException"),
    unhandledRejection: addedOf("unhandledRejection"),
  };
}

let errorSpy: ReturnType<typeof jest.spyOn>;
let warnSpy: ReturnType<typeof jest.spyOn>;

function stderrText(): string {
  return [...errorSpy.mock.calls, ...warnSpy.mock.calls]
    .map((call: Array<unknown>): string => {
      return call
        .map((argument: unknown): string => {
          return argument instanceof Error
            ? String(argument.stack)
            : String(argument);
        })
        .join(" ");
    })
    .join("\n");
}

// The exit code an uncaught exception sets, put back after each test.
let exitCodeBefore: typeof process.exitCode;

beforeEach(() => {
  errorSpy = jest.spyOn(console, "error").mockImplementation((): void => {});
  warnSpy = jest.spyOn(console, "warn").mockImplementation((): void => {});
  jest.spyOn(console, "info").mockImplementation((): void => {});
  jest.spyOn(console, "debug").mockImplementation((): void => {});
  // The timer that ends a process whose shutdown runs past its deadline.
  jest.useFakeTimers();
  exitCodeBefore = process.exitCode;
});

afterEach(() => {
  for (const entry of added.splice(0)) {
    process.removeListener(entry.event as "exit", entry.listener);
  }

  jest.clearAllTimers();
  jest.useRealTimers();
  process.exitCode = exitCodeBefore;
  jest.restoreAllMocks();
});

describe("Process.ts crash lines", () => {
  test.each([
    ConfigLogLevel.DEBUG,
    ConfigLogLevel.INFO,
    ConfigLogLevel.WARN,
    ConfigLogLevel.ERROR,
  ])(
    "at LOG_LEVEL=%s an uncaught exception is printed to stderr",
    (level: ConfigLogLevel) => {
      const loaded: Loaded = loadProcess(level);

      loaded.uncaughtException(new Error("the disk is on fire"));

      // ProcessFaults' line names the process and says it exits (#12922).
      expect(stderrText()).toContain("Uncaught exception in ");
      expect(stderrText()).toContain("Exiting with code 1");
      expect(stderrText()).toContain("the disk is on fire");
      expect(loaded.shutdown).toHaveBeenCalledTimes(1);
    },
  );

  test.each([
    ConfigLogLevel.DEBUG,
    ConfigLogLevel.INFO,
    ConfigLogLevel.WARN,
    ConfigLogLevel.ERROR,
  ])(
    "at LOG_LEVEL=%s an unhandled rejection is printed to stderr",
    (level: ConfigLogLevel) => {
      const loaded: Loaded = loadProcess(level);
      const rejected: Promise<unknown> = Promise.reject(
        new Error("nobody waited"),
      );
      rejected.catch((): void => {});

      loaded.unhandledRejection(new Error("nobody waited"), rejected);

      // ProcessFaults' line names the process and its reason (#12922).
      expect(stderrText()).toContain("Unhandled promise rejection in ");
      expect(stderrText()).toContain("nobody waited");
    },
  );

  test("LOG_LEVEL=OFF, chosen on purpose, still prints nothing", () => {
    const loaded: Loaded = loadProcess(ConfigLogLevel.OFF);

    loaded.uncaughtException(new Error("quiet please"));

    expect(errorSpy).not.toHaveBeenCalled();
    expect(warnSpy).not.toHaveBeenCalled();
  });

  test("a crash's error is redacted as every line is", () => {
    const loaded: Loaded = loadProcess(ConfigLogLevel.ERROR);

    loaded.uncaughtException(
      new Error(
        "connect failed for postgres://oneuptime:hunter2-very-secret@db:5432/oneuptime",
      ),
    );

    expect(stderrText()).not.toContain("hunter2-very-secret");
    expect(stderrText()).toContain("connect failed");
  });
});
