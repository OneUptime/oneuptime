import { AppApiHostname } from "../../../../Server/EnvironmentConfig";
import logger from "../../../../Server/Utils/Logger";
import SelfMonitoringSettingsReader from "../../../../Server/Utils/SelfMonitoring/SelfMonitoringSettingsReader";
import SelfMonitoringWatcher from "../../../../Server/Utils/SelfMonitoring/SelfMonitoringWatcher";
import Telemetry from "../../../../Server/Utils/Telemetry";
import type { SelfMonitoringTarget } from "../../../../Server/Utils/Telemetry/SelfMonitoringExport";
import { SELF_MONITORING_READ_INTERVAL_IN_MS } from "../../../../Types/SelfMonitoring/SelfMonitoring";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * EACH APP PROCESS TAKES UP WHETHER ONEUPTIME MONITORS ITSELF (#12833): it
 * reads the settings when it starts and every minute after, sends its own
 * telemetry to the App's own OTLP address with the key while it is on, and
 * stops when it is off - no restart. A read that fails changes nothing.
 */

type WatcherInternals = {
  timer: ReturnType<typeof setInterval> | null;
  ingestionKey: string | null;
  isReadFailing: boolean;
  reading: Promise<void>;
};

const internals: WatcherInternals =
  SelfMonitoringWatcher as unknown as WatcherInternals;

const ENDPOINT: string = `http://${AppApiHostname.toString()}/otlp`;

let readSendingKey: SpyInstance<
  typeof SelfMonitoringSettingsReader.readSendingKey
>;
let apply: SpyInstance<typeof Telemetry.applySelfMonitoring>;
let warn: SpyInstance<typeof logger.warn>;
let answers: Array<string | null | Error>;

beforeEach(() => {
  SelfMonitoringWatcher.stop();
  internals.ingestionKey = null;
  internals.isReadFailing = false;
  internals.reading = Promise.resolve();
  answers = [];

  readSendingKey = jest
    .spyOn(SelfMonitoringSettingsReader, "readSendingKey")
    .mockImplementation(async (): Promise<string | null> => {
      const answer: string | null | Error | undefined = answers.shift();

      if (answer instanceof Error) {
        throw answer;
      }

      return answer === undefined ? null : answer;
    });
  apply = jest
    .spyOn(Telemetry, "applySelfMonitoring")
    .mockResolvedValue(undefined);
  warn = jest.spyOn(logger, "warn").mockImplementation(() => {
    return undefined as never;
  }) as unknown as SpyInstance<typeof logger.warn>;
});

afterEach(() => {
  SelfMonitoringWatcher.stop();
  jest.useRealTimers();
  jest.restoreAllMocks();
});

const appliedTargets: () => Array<SelfMonitoringTarget | null> =
  (): Array<SelfMonitoringTarget | null> => {
    return apply.mock.calls.map(
      (call: Parameters<typeof Telemetry.applySelfMonitoring>) => {
        return call[0];
      },
    );
  };

describe("an App process that reads Monitor This OneUptime", () => {
  test("sends to the App's own OTLP address with the key while it is on", async () => {
    answers = ["the-key"];

    await SelfMonitoringWatcher.readNow();

    expect(SelfMonitoringWatcher.getAppEndpoint()).toBe(ENDPOINT);
    expect(appliedTargets()).toEqual([
      { endpoint: ENDPOINT, ingestionKey: "the-key" },
    ]);
    // What it tells the global probes in their /alive answer.
    expect(SelfMonitoringWatcher.getIngestionKey()).toBe("the-key");
  });

  test("stops sending once it is off, and tells the probes no key", async () => {
    answers = ["the-key", null];

    await SelfMonitoringWatcher.readNow();
    await SelfMonitoringWatcher.readNow();

    expect(appliedTargets()).toEqual([
      { endpoint: ENDPOINT, ingestionKey: "the-key" },
      null,
    ]);
    expect(SelfMonitoringWatcher.getIngestionKey()).toBeNull();
  });

  test("a read that fails changes nothing, and is told once until a read works again", async () => {
    answers = [
      "the-key",
      new Error("PostgreSQL is down"),
      new Error("PostgreSQL is still down"),
      "the-key",
      new Error("PostgreSQL is down again"),
    ];

    await SelfMonitoringWatcher.readNow();
    await SelfMonitoringWatcher.readNow();
    await SelfMonitoringWatcher.readNow();

    // Still sending, with the key it had.
    expect(appliedTargets()).toEqual([
      { endpoint: ENDPOINT, ingestionKey: "the-key" },
    ]);
    expect(SelfMonitoringWatcher.getIngestionKey()).toBe("the-key");

    const toldOnce: number = warn.mock.calls.filter(
      (call: Parameters<typeof logger.warn>) => {
        return String(call[0]).includes(
          "Could not read whether OneUptime monitors itself",
        );
      },
    ).length;
    expect(toldOnce).toBe(1);

    await SelfMonitoringWatcher.readNow();
    await SelfMonitoringWatcher.readNow();

    expect(
      warn.mock.calls.filter((call: Parameters<typeof logger.warn>) => {
        return String(call[0]).includes(
          "Could not read whether OneUptime monitors itself",
        );
      }).length,
    ).toBe(2);
  });

  test("reads asked for together run one after another, in order", async () => {
    answers = ["first", null, "third"];

    const order: Array<string> = [];
    apply.mockImplementation(
      async (target: SelfMonitoringTarget | null): Promise<void> => {
        // The first apply is the slowest: a later read must still wait for it.
        if (target?.ingestionKey === "first") {
          await new Promise<void>((resolve: () => void) => {
            setTimeout(resolve, 20);
          });
        }

        order.push(target ? target.ingestionKey : "off");
      },
    );

    await Promise.all([
      SelfMonitoringWatcher.readNow(),
      SelfMonitoringWatcher.readNow(),
      SelfMonitoringWatcher.readNow(),
    ]);

    expect(order).toEqual(["first", "off", "third"]);
    expect(SelfMonitoringWatcher.getIngestionKey()).toBe("third");
  });

  test("a read that throws where nothing should never stops the reads after it", async () => {
    answers = ["the-key", "the-key"];
    apply.mockRejectedValueOnce(new Error("never expected"));

    await expect(SelfMonitoringWatcher.readNow()).resolves.toBeUndefined();
    await SelfMonitoringWatcher.readNow();

    expect(apply).toHaveBeenCalledTimes(2);
  });

  test("reads when it starts and every minute after, once however often it is started", async () => {
    jest.useFakeTimers();
    const readNow: SpyInstance<typeof SelfMonitoringWatcher.readNow> = jest
      .spyOn(SelfMonitoringWatcher, "readNow")
      .mockResolvedValue(undefined);

    SelfMonitoringWatcher.start();
    SelfMonitoringWatcher.start();

    expect(readNow).toHaveBeenCalledTimes(1);

    jest.advanceTimersByTime(SELF_MONITORING_READ_INTERVAL_IN_MS);
    expect(readNow).toHaveBeenCalledTimes(2);

    SelfMonitoringWatcher.stop();
    jest.advanceTimersByTime(SELF_MONITORING_READ_INTERVAL_IN_MS * 3);
    expect(readNow).toHaveBeenCalledTimes(2);
    expect(readSendingKey).not.toHaveBeenCalled();
  });
});
